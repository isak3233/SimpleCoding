#[cfg(not(target_os = "android"))]
fn main() -> anyhow::Result<()> {
    if let Some(dir) = std::env::var_os("SIMPLECODING_SCREENSHOT") {
        return simplecoding_mobile::screenshots(std::path::Path::new(&dir));
    }
    simplecoding_mobile::run(
        std::path::PathBuf::from(
            std::env::var_os("HOME").ok_or_else(|| anyhow::anyhow!("Missing HOME"))?,
        )
        .join(".local/share/simplecoding-mobile"),
    )
}
#[cfg(target_os = "android")]
fn main() {}
