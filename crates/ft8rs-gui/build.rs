fn main() {
    ft8rs_build::emit_version();
    #[cfg(windows)]
    let attrs = tauri_build::Attributes::new()
        .windows_attributes(tauri_build::WindowsAttributes::new().window_icon_path(windows_icon()));
    #[cfg(not(windows))]
    let attrs = tauri_build::Attributes::new();
    tauri_build::try_build(attrs).expect("build ft8.rs application resources");
}

// Supply Tauri's resource compiler with the multi-resolution product icon.
#[cfg(windows)]
fn windows_icon() -> std::path::PathBuf {
    use std::path::PathBuf;
    println!("cargo:rerun-if-changed=assets/ft8rs.png");
    let rgba = image::open("assets/ft8rs.png")
        .expect("read application icon")
        .to_rgba8();
    let mut dir = ico::IconDir::new(ico::ResourceType::Icon);
    for size in [16u32, 24, 32, 48, 64, 128, 256] {
        let resized =
            image::imageops::resize(&rgba, size, size, image::imageops::FilterType::Lanczos3);
        let img = ico::IconImage::from_rgba_data(size, size, resized.into_raw());
        if let Ok(entry) = ico::IconDirEntry::encode(&img) {
            dir.add_entry(entry);
        }
    }

    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("ft8rs.ico");
    dir.write(std::fs::File::create(&out).expect("create icon"))
        .expect("write icon");
    out
}
