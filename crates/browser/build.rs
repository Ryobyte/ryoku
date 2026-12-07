fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    // The Ryoku icon. Building without it is fine if the resource compiler is missing.
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=ryoku.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("ryoku.ico");
        res.set("ProductName", "Ryoku");
        res.set("FileDescription", "Ryoku");
        if let Err(err) = res.compile() {
            println!("cargo:warning=Icon not embedded: {err}");
        }
    }

    // On Linux, embed `$ORIGIN` into RPATH so the packaged binary locates `libcef.so`
    // and Chromium shared libraries in its own directory without LD_LIBRARY_PATH hacks.
    #[cfg(target_os = "linux")]
    {
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/lib");
    }
}
