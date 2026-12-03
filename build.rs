use slint_build::{CompilerConfiguration, EmbedResourcesKind};

fn main() {
    // Embed fonts and SVG icons into the exe so it works on any PC.
    let config = CompilerConfiguration::new().embed_resources(EmbedResourcesKind::EmbedFiles);
    slint_build::compile_with_config("ui/latteify.slint", config).unwrap();
}
