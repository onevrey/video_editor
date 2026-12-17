//! Встроенные публикаторы TikTok и YouTube Shorts.
//!
//! Python-скрипты лежат в `scripts/` и собираются в бинарник. При публикации
//! они распаковываются в `%LOCALAPPDATA%\VideoStudio\uploaders` и запускаются
//! через `pythonw.exe` без окна консоли. Снаружи скрипты отказываются
//! работать: им нужен `VIDEO_STUDIO_INTERNAL=1` и JSON-задание в stdin,
//! поэтому запустить их отдельно от приложения и что-то опубликовать нельзя.

use std::{
    fs,
    path::{Path, PathBuf},
};

const TIKTOK: &str = "tiktok";
const YOUTUBE: &str = "youtube";

fn script_for(platform: &str) -> Option<(&'static str, &'static str)> {
    match platform {
        TIKTOK => Some((
            "publish_tiktok.py",
            include_str!("../scripts/publish_tiktok.py"),
        )),
        YOUTUBE => Some((
            "publish_youtube.py",
            include_str!("../scripts/publish_youtube.py"),
        )),
        _ => None,
    }
}

/// Папка с распакованными публикаторами: `%LOCALAPPDATA%\VideoStudio\uploaders`.
fn root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("VideoStudio")
        .join("uploaders")
}

/// Распаковывает встроенный скрипт публикатора и возвращает путь к нему.
/// Файл обновляется, если встроенная версия отличается от версии на диске.
pub fn prepare(platform: &str) -> Result<PathBuf, String> {
    prepare_in(&root(), platform)
}

fn prepare_in(base: &Path, platform: &str) -> Result<PathBuf, String> {
    let (name, contents) =
        script_for(platform).ok_or_else(|| format!("Неизвестный публикатор: «{platform}»"))?;
    fs::create_dir_all(base).map_err(|error| {
        format!(
            "Не удалось подготовить папку публикаторов ({}): {error}",
            base.display()
        )
    })?;
    let path = base.join(name);
    if fs::read(&path).ok().as_deref() != Some(contents.as_bytes()) {
        fs::write(&path, contents).map_err(|error| {
            format!(
                "Не удалось записать скрипт публикатора ({}): {error}",
                path.display()
            )
        })?;
    }
    Ok(path)
}

/// Ищет `pythonw.exe` с установленным Playwright: сначала окружения прежних
/// загрузчиков, затем системный Python из `PATH`.
pub fn python(platform: &str) -> PathBuf {
    if let Some(override_path) = std::env::var_os("VIDEO_STUDIO_PYTHONW") {
        let path = PathBuf::from(override_path);
        if path.is_file() {
            return path;
        }
    }

    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    if let Some(base) = &local_app_data {
        let app = match platform {
            TIKTOK => "TikTokUploader",
            YOUTUBE => "YouTubeShortsUploader",
            _ => "VideoStudio",
        };
        for candidate in [
            base.join(app)
                .join("venv")
                .join("Scripts")
                .join("pythonw.exe"),
            base.join("VideoStudio")
                .join("venv")
                .join("Scripts")
                .join("pythonw.exe"),
        ] {
            if candidate.is_file() {
                return candidate;
            }
        }
    }

    PathBuf::from("pythonw")
}

#[cfg(test)]
mod tests {
    use super::{prepare_in, script_for, TIKTOK, YOUTUBE};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn bundles_both_publishers_as_single_files() {
        let (tiktok_name, tiktok) = script_for(TIKTOK).unwrap();
        let (youtube_name, youtube) = script_for(YOUTUBE).unwrap();
        assert_eq!(tiktok_name, "publish_tiktok.py");
        assert_eq!(youtube_name, "publish_youtube.py");
        assert!(tiktok.contains("VIDEO_STUDIO_INTERNAL"));
        assert!(youtube.contains("VIDEO_STUDIO_INTERNAL"));
        assert!(script_for("unknown").is_none());
    }

    #[test]
    fn extracts_embedded_scripts_and_refreshes_them() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let base =
            std::env::temp_dir().join(format!("vs-uploaders-{}-{stamp}", std::process::id()));
        let script = prepare_in(&base, YOUTUBE).unwrap();
        assert_eq!(script.file_name().unwrap(), "publish_youtube.py");

        std::fs::write(&script, "broken").unwrap();
        prepare_in(&base, YOUTUBE).unwrap();
        let contents = std::fs::read_to_string(&script).unwrap();
        assert!(contents.contains("def run_request"));

        let _ = std::fs::remove_dir_all(&base);
    }
}
