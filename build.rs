use slint_build::{CompilerConfiguration, EmbedResourcesKind};

fn main() {
    // Embed fonts and SVG icons into the exe so it works on any PC.
    let config = CompilerConfiguration::new().embed_resources(EmbedResourcesKind::EmbedFiles);
    slint_build::compile_with_config("ui/latteify.slint", config).unwrap();

    // Exe icon + name shown in Explorer / Task Manager.
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/latteify.ico");
        res.set("ProductName", "Latteify");
        res.set("FileDescription", "Latteify");
        res.set("InternalName", "Latteify");
        res.set("OriginalFilename", "Latteify.exe");
        res.set("CompanyName", "Latteify");
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed the exe icon: {e}");
        }
    }
}
