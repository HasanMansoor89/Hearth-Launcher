fn main() {
    println!("cargo:rerun-if-changed=assets/hearth_a.ico");

    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/hearth_a.ico");
        res.set("ProductName", "Hearth Launcher");
        res.set("FileDescription", "Hearth Launcher");
        if let Err(err) = res.compile() {
            panic!("Failed to embed Windows executable icon resource: {err}");
        }
    }
}
