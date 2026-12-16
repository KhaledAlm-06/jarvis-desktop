use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn find_webview2_loader(out_dir: &Path) -> Option<PathBuf> {
    let target_build_dir = out_dir.parent()?.parent()?;
    if let Ok(entries) = fs::read_dir(target_build_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("webview2-com-sys-") {
                let candidate = entry.path().join("out").join("x64").join("WebView2Loader.dll");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn main() {
    tauri_build::build();

    if let Ok(out_dir_str) = env::var("OUT_DIR") {
        let out_dir = PathBuf::from(out_dir_str);
        if let Some(loader) = find_webview2_loader(&out_dir) {
            if let Some(profile_dir) = out_dir
                .parent()
                .and_then(|p| p.parent())
                .and_then(|p| p.parent())
            {
                let dest = profile_dir.join("WebView2Loader.dll");
                let _ = fs::copy(&loader, &dest);
                let deps_dir = profile_dir.join("deps");
                if deps_dir.is_dir() {
                    let _ = fs::copy(&loader, deps_dir.join("WebView2Loader.dll"));
                }
            }
        }
    }
}
