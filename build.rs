fn main() {
    #[cfg(target_os = "windows")]
    {
        let ico = std::path::Path::new("packaging/lazeriq.ico");
        if ico.is_file() {
            println!("cargo:rerun-if-changed=packaging/lazeriq.ico");
            let mut res = winresource::WindowsResource::new();
            res.set_icon("packaging/lazeriq.ico");
            res.set("ProductName", "LAZERIQ");
            res.set("FileDescription", "LAZERIQ — osu!lazer Coach & Real-Time Analytics");
            if let Err(err) = res.compile() {
                println!("cargo:warning=Failed to embed Windows icon resource: {err}");
            }
        }
    }
}
