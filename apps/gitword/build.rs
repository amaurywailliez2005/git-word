//! Sous Windows, met l'icône (la montagne orange) dans gitword.exe.
fn main() {
    println!("cargo::rerun-if-changed=../../assets/icon.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/icon.ico");
        res.set("ProductName", "Git Word");
        res.set("FileDescription", "Git Word");
        if let Err(e) = res.compile() {
            println!("cargo::warning=icône non ajoutée : {e}");
        }
    }
}
