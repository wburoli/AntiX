fn main() {
    #[cfg(windows)]
    {
        let ico_path = std::path::Path::new("assets/antix_glossy.ico");
        if ico_path.exists() {
            println!("cargo:rerun-if-changed=assets/antix_glossy.ico");
            let mut res = winres::WindowsResource::new();
            res.set_icon("assets/antix_glossy.ico");
            let _ = res.compile();
        }
    }
}
