fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=ui/app.ico");
        winresource::WindowsResource::new()
            .set_icon("ui/app.ico")
            .compile()
            .expect("failed to embed Windows icon");
    }
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/main.slint", config).expect("failed to compile UI");
}
