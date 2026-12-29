//! Compiles the Slint UI into Rust code at build time.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The tests find the controls by the names of their components, which only
    // a build with this keeps. Released programs do without.
    let tested = std::env::var("PROFILE").is_ok_and(|profile| profile == "debug");
    let configuration = slint_build::CompilerConfiguration::new()
        .with_debug_info(tested)
        // `lang/<language>/LC_MESSAGES/app.po`, built into the program. The
        // texts are found by themselves, not by the component they are in.
        .with_bundled_translations("lang")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    println!("cargo:rerun-if-changed=lang");
    slint_build::compile_with_config("ui/app.slint", configuration)?;
    Ok(())
}
