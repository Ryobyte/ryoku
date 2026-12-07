use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;
use url::Url;
use uuid::Uuid;
use zeroize::Zeroize;

const VERIFIER_PLAINTEXT: &[u8] = b"novarust-local-vault-verifier-v1";
const VERIFIER_AAD: &[u8] = b"vault_meta:v1";

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("Failed to create vault directory: {0}")]
    Io(#[from] std::io::Error),

    #[error("SQLite vault error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("Vault is already initialized")]
    AlreadyInitialized,

    #[error("Vault has not been initialized yet")]
    NotInitialized,

    #[error("Vault is locked — unlock with your master password first")]
    Locked,

    #[error("Master password must be at least 6 characters")]
    WeakMasterPassword,

    #[error("Invalid master password")]
    InvalidMasterPassword,

    #[error("Encryption/decryption failed")]
    Crypto,

    #[error("Invalid credential input: {0}")]
    InvalidInput(String),
}

/// Public status of the local encrypted password vault.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultStatus {
    pub initialized: bool,
    pub unlocked: bool,
    pub entry_count: usize,
    pub db_path: String,
}

/// Decrypted credential returned when the vault is unlocked.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CredentialEntry {
    pub id: String,
    pub origin: String,
    pub domain: String,
    pub title: String,
    pub username: String,
    pub password: String,
    pub notes: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Request payload to create or update a local saved credential.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertCredentialRequest {
    #[serde(default)]
    pub id: Option<String>,
    pub origin: String,
    #[serde(default)]
    pub title: String,
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct SecretPayload {
    password: String,
    notes: String,
}

/// Local-only AES-256-GCM + Argon2id encrypted password vault stored in SQLite.
#[derive(Clone)]
pub struct PasswordVault {
    conn: Arc<Mutex<Connection>>,
    master_key: Arc<RwLock<Option<[u8; 32]>>>,
    db_path_label: String,
}

impl PasswordVault {
    /// Opens (or creates) the persistent SQLite vault in the OS-native app data directory.
    pub fn open(path: Option<PathBuf>) -> Result<Self, VaultError> {
        let resolved = path.unwrap_or_else(default_vault_path);
        let label = resolved.display().to_string();

        let conn = if resolved == Path::new(":memory:") {
            Connection::open_in_memory()?
        } else {
            if let Some(parent) = resolved.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let c = Connection::open(&resolved)?;
            c.pragma_update(None, "journal_mode", "WAL")?;
            c.pragma_update(None, "synchronous", "FULL")?;
            c
        };

        init_schema(&conn)?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            master_key: Arc::new(RwLock::new(None)),
            db_path_label: label,
        })
    }

    /// Creates an in-memory encrypted vault (ideal for unit tests).
    pub fn open_in_memory() -> Result<Self, VaultError> {
        Self::open(Some(PathBuf::from(":memory:")))
    }

    /// Returns whether the vault is initialized, currently unlocked, and how many credentials exist.
    pub fn status(&self) -> Result<VaultStatus, VaultError> {
        let conn = self.conn.lock().expect("vault mutex poisoned");
        let initialized: bool = conn
            .query_row("SELECT COUNT(*) FROM vault_meta WHERE id = 1", [], |row| {
                row.get::<_, i64>(0)
            })?
            > 0;

        let entry_count: usize = conn
            .query_row("SELECT COUNT(*) FROM credentials", [], |row| {
                row.get::<_, i64>(0)
            })?
            .max(0) as usize;

        let unlocked = self
            .master_key
            .read()
            .expect("key lock poisoned")
            .is_some();

        Ok(VaultStatus {
            initialized,
            unlocked,
            entry_count,
            db_path: self.db_path_label.clone(),
        })
    }

    /// Initializes a brand-new local vault with a Master Password and unlocks it immediately.
    pub fn setup(&self, master_password: &str) -> Result<VaultStatus, VaultError> {
        if master_password.chars().count() < 6 {
            return Err(VaultError::WeakMasterPassword);
        }

        let conn = self.conn.lock().expect("vault mutex poisoned");
        let exists: i64 =
            conn.query_row("SELECT COUNT(*) FROM vault_meta WHERE id = 1", [], |row| {
                row.get(0)
            })?;
        if exists > 0 {
            return Err(VaultError::AlreadyInitialized);
        }

        let mut salt = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut salt);

        let key = derive_key(master_password, &salt)?;
        let (nonce, ct) = encrypt_bytes(&key, VERIFIER_PLAINTEXT, VERIFIER_AAD)?;

        let now = unix_epoch_secs();
        conn.execute(
            "INSERT INTO vault_meta (id, salt, verifier_nonce, verifier_ct, created_at)
             VALUES (1, ?1, ?2, ?3, ?4)",
            params![salt.as_slice(), nonce.as_slice(), ct.as_slice(), now],
        )?;
        drop(conn);

        *self.master_key.write().expect("key lock poisoned") = Some(key);
        self.status()
    }

    /// Unlocks an initialized vault after verifying the Master Password via Argon2id + AES-GCM.
    pub fn unlock(&self, master_password: &str) -> Result<VaultStatus, VaultError> {
        let conn = self.conn.lock().expect("vault mutex poisoned");
        let meta: Option<(Vec<u8>, Vec<u8>, Vec<u8>)> = conn
            .query_row(
                "SELECT salt, verifier_nonce, verifier_ct FROM vault_meta WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        drop(conn);

        let Some((salt, nonce, ct)) = meta else {
            return Err(VaultError::NotInitialized);
        };

        let key = derive_key(master_password, &salt)?;
        let decrypted = decrypt_bytes(&key, &nonce, &ct, VERIFIER_AAD)
            .map_err(|_| VaultError::InvalidMasterPassword)?;
        if decrypted.as_slice() != VERIFIER_PLAINTEXT {
            return Err(VaultError::InvalidMasterPassword);
        }

        *self.master_key.write().expect("key lock poisoned") = Some(key);
        self.status()
    }

    /// Locks the vault and zeroes the in-memory encryption key.
    pub fn lock(&self) -> Result<VaultStatus, VaultError> {
        let mut guard = self.master_key.write().expect("key lock poisoned");
        if let Some(mut key) = guard.take() {
            key.zeroize();
        }
        drop(guard);
        self.status()
    }

    /// Lists all saved credentials (decrypted). Requires unlocked vault.
    pub fn list(&self) -> Result<Vec<CredentialEntry>, VaultError> {
        let key = self.require_key()?;
        let conn = self.conn.lock().expect("vault mutex poisoned");

        let mut stmt = conn.prepare(
            "SELECT id, origin, domain, title, username, secret_nonce, secret_ct, created_at, updated_at
             FROM credentials ORDER BY updated_at DESC",
        )?;

        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Vec<u8>>(5)?,
                row.get::<_, Vec<u8>>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, i64>(8)?,
            ))
        })?;

        let mut entries = Vec::new();
        for row in rows {
            let (id, origin, domain, title, username, nonce, ct, created_at, updated_at) = row?;
            let secret = decrypt_secret(&key, &id, &nonce, &ct)?;
            entries.push(CredentialEntry {
                id,
                origin,
                domain,
                title,
                username,
                password: secret.password,
                notes: secret.notes,
                created_at,
                updated_at,
            });
        }

        Ok(entries)
    }

    /// Finds credentials matching a host or URL (e.g., `www.pinterest.com` matches `pinterest.com`).
    pub fn lookup_for_site(&self, host_or_url: &str) -> Result<Vec<CredentialEntry>, VaultError> {
        let target_domain = normalize_domain(host_or_url);
        if target_domain.is_empty() {
            return Ok(Vec::new());
        }

        let all = self.list()?;
        Ok(all
            .into_iter()
            .filter(|entry| {
                entry.domain == target_domain
                    || target_domain.ends_with(&format!(".{}", entry.domain))
            })
            .collect())
    }

    /// Saves a new credential or updates an existing one (matching `id`, or same `domain` + `username`).
    pub fn upsert(&self, req: UpsertCredentialRequest) -> Result<CredentialEntry, VaultError> {
        let key = self.require_key()?;
        let origin = normalize_origin(&req.origin);
        let domain = normalize_domain(&req.origin);
        let username = req.username.trim().to_string();

        if domain.is_empty() {
            return Err(VaultError::InvalidInput("Valid site URL or domain is required".to_string()));
        }
        if username.is_empty() {
            return Err(VaultError::InvalidInput("Username or email is required".to_string()));
        }
        if req.password.is_empty() {
            return Err(VaultError::InvalidInput("Password cannot be empty".to_string()));
        }

        let title = if req.title.trim().is_empty() {
            domain.clone()
        } else {
            req.title.trim().to_string()
        };

        let conn = self.conn.lock().expect("vault mutex poisoned");
        let now = unix_epoch_secs();

        // Reuse existing ID if updating by explicit ID or matching (domain, username).
        let existing_id: Option<(String, i64)> = if let Some(ref explicit_id) = req.id {
            conn.query_row(
                "SELECT id, created_at FROM credentials WHERE id = ?1",
                params![explicit_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        } else {
            conn.query_row(
                "SELECT id, created_at FROM credentials WHERE domain = ?1 AND lower(username) = lower(?2)",
                params![&domain, &username],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        };

        let (id, created_at) = existing_id.unwrap_or_else(|| (Uuid::new_v4().to_string(), now));

        let payload = SecretPayload {
            password: req.password.clone(),
            notes: req.notes.clone(),
        };
        let payload_bytes = serde_json::to_vec(&payload).map_err(|_| VaultError::Crypto)?;
        let (nonce, ct) = encrypt_bytes(&key, &payload_bytes, id.as_bytes())?;

        conn.execute(
            "INSERT INTO credentials (id, origin, domain, title, username, secret_nonce, secret_ct, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
               origin = excluded.origin,
               domain = excluded.domain,
               title = excluded.title,
               username = excluded.username,
               secret_nonce = excluded.secret_nonce,
               secret_ct = excluded.secret_ct,
               updated_at = excluded.updated_at",
            params![
                &id,
                &origin,
                &domain,
                &title,
                &username,
                nonce.as_slice(),
                ct.as_slice(),
                created_at,
                now
            ],
        )?;

        Ok(CredentialEntry {
            id,
            origin,
            domain,
            title,
            username,
            password: req.password,
            notes: req.notes,
            created_at,
            updated_at: now,
        })
    }

    /// Deletes a saved credential by ID. Requires unlocked vault.
    pub fn delete(&self, id: &str) -> Result<bool, VaultError> {
        let _key = self.require_key()?;
        let conn = self.conn.lock().expect("vault mutex poisoned");
        let affected = conn.execute("DELETE FROM credentials WHERE id = ?1", params![id])?;
        Ok(affected > 0)
    }

    /// Generates a cryptographically strong random password locally.
    pub fn generate_password(length: usize, include_symbols: bool) -> String {
        let len = length.clamp(8, 64);
        let lower = b"abcdefghijkmnopqrstuvwxyz";
        let upper = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
        let digits = b"23456789";
        let symbols = b"!@#$%^&*-_=+?";

        let mut alphabet = Vec::new();
        alphabet.extend_from_slice(lower);
        alphabet.extend_from_slice(upper);
        alphabet.extend_from_slice(digits);
        if include_symbols {
            alphabet.extend_from_slice(symbols);
        }

        let mut rng = rand::thread_rng();
        let mut out = Vec::with_capacity(len);
        // Guarantee at least one character from each active class.
        out.push(lower[(rng.next_u32() as usize) % lower.len()]);
        out.push(upper[(rng.next_u32() as usize) % upper.len()]);
        out.push(digits[(rng.next_u32() as usize) % digits.len()]);
        if include_symbols {
            out.push(symbols[(rng.next_u32() as usize) % symbols.len()]);
        }

        while out.len() < len {
            let idx = (rng.next_u32() as usize) % alphabet.len();
            out.push(alphabet[idx]);
        }

        // Fisher-Yates shuffle
        for i in (1..out.len()).rev() {
            let j = (rng.next_u32() as usize) % (i + 1);
            out.swap(i, j);
        }

        String::from_utf8(out).expect("ASCII password bytes are valid UTF-8")
    }

    fn require_key(&self) -> Result<[u8; 32], VaultError> {
        self.master_key
            .read()
            .expect("key lock poisoned")
            .ok_or(VaultError::Locked)
    }
}

fn derive_key(master_password: &str, salt: &[u8]) -> Result<[u8; 32], VaultError> {
    // Balanced Argon2id parameters (19 MiB RAM, 2 iterations, 1 lane — OWASP minimum for responsive desktop unlock).
    let params = Params::new(19 * 1024, 2, 1, Some(32)).map_err(|_| VaultError::Crypto)?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut output = [0u8; 32];
    argon2
        .hash_password_into(master_password.as_bytes(), salt, &mut output)
        .map_err(|_| VaultError::Crypto)?;
    Ok(output)
}

fn encrypt_bytes(
    key: &[u8; 32],
    plaintext: &[u8],
    aad: &[u8],
) -> Result<([u8; 12], Vec<u8>), VaultError> {
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(
            nonce,
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| VaultError::Crypto)?;
    Ok((nonce_bytes, ciphertext))
}

fn decrypt_bytes(
    key: &[u8; 32],
    nonce_bytes: &[u8],
    ciphertext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, VaultError> {
    if nonce_bytes.len() != 12 {
        return Err(VaultError::Crypto);
    }
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let nonce = Nonce::from_slice(nonce_bytes);
    cipher
        .decrypt(
            nonce,
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| VaultError::Crypto)
}

fn decrypt_secret(
    key: &[u8; 32],
    id: &str,
    nonce: &[u8],
    ct: &[u8],
) -> Result<SecretPayload, VaultError> {
    let plaintext = decrypt_bytes(key, nonce, ct, id.as_bytes())?;
    serde_json::from_slice(&plaintext).map_err(|_| VaultError::Crypto)
}

fn normalize_origin(input: &str) -> String {
    let trimmed = input.trim();
    if let Ok(url) = Url::parse(trimmed) {
        if let Some(host) = url.host_str() {
            return match url.port() {
                Some(p) => format!("{}://{host}:{p}", url.scheme()),
                None => format!("{}://{host}", url.scheme()),
            };
        }
    }
    format!("https://{}", normalize_domain(trimmed))
}

pub fn normalize_domain(input: &str) -> String {
    let trimmed = input.trim();
    if let Ok(url) = Url::parse(trimmed) {
        if let Some(host) = url.host_str() {
            return host.to_ascii_lowercase().trim_start_matches("www.").to_string();
        }
    }
    trimmed
        .to_ascii_lowercase()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or_default()
        .trim_start_matches("www.")
        .to_string()
}

fn default_vault_path() -> PathBuf {
    if let Some(dirs) = directories::ProjectDirs::from("io", "novarust", "browser") {
        dirs.data_local_dir().join("vault.sqlite")
    } else {
        std::env::temp_dir()
            .join("novarust-browser")
            .join("vault.sqlite")
    }
}

fn init_schema(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS vault_meta (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            salt BLOB NOT NULL,
            verifier_nonce BLOB NOT NULL,
            verifier_ct BLOB NOT NULL,
            created_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS credentials (
            id TEXT PRIMARY KEY,
            origin TEXT NOT NULL,
            domain TEXT NOT NULL,
            title TEXT NOT NULL,
            username TEXT NOT NULL,
            secret_nonce BLOB NOT NULL,
            secret_ct BLOB NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_credentials_domain ON credentials (domain);",
    )
}

fn unix_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_encrypted_vault_lifecycle_works() {
        let vault = PasswordVault::open_in_memory().unwrap();
        let st = vault.status().unwrap();
        assert!(!st.initialized);
        assert!(!st.unlocked);

        // Setup with master password
        let st = vault.setup("super-secret-master").unwrap();
        assert!(st.initialized);
        assert!(st.unlocked);

        // Save Pinterest credential
        let saved = vault
            .upsert(UpsertCredentialRequest {
                id: None,
                origin: "https://www.pinterest.com/login/".to_string(),
                title: "Pinterest".to_string(),
                username: "adham@example.com".to_string(),
                password: "MyPinterestPassword!99".to_string(),
                notes: "Personal account".to_string(),
            })
            .unwrap();
        assert_eq!(saved.domain, "pinterest.com");

        // Domain lookup matches subdomain & bare domain
        let matches = vault.lookup_for_site("https://pinterest.com").unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].password, "MyPinterestPassword!99");

        // Lock clears in-memory key and blocks reads
        vault.lock().unwrap();
        assert!(matches!(vault.list(), Err(VaultError::Locked)));

        // Wrong master password rejected
        assert!(matches!(
            vault.unlock("wrong-password"),
            Err(VaultError::InvalidMasterPassword)
        ));

        // Correct master password unlocks and decrypts cleanly
        vault.unlock("super-secret-master").unwrap();
        let listed = vault.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].username, "adham@example.com");

        // Delete removes entry
        assert!(vault.delete(&saved.id).unwrap());
        assert_eq!(vault.list().unwrap().len(), 0);
    }

    #[test]
    fn password_generator_meets_strength_constraints() {
        let pw = PasswordVault::generate_password(20, true);
        assert_eq!(pw.len(), 20);
        assert!(pw.chars().any(|c| c.is_ascii_lowercase()));
        assert!(pw.chars().any(|c| c.is_ascii_uppercase()));
        assert!(pw.chars().any(|c| c.is_ascii_digit()));
    }
}
