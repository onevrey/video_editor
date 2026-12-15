//! Встроенные загрузчики TikTok и YouTube Shorts.
//!
//! Скрипты собраны в бинарник и при первом запуске публикации распаковываются
//! в служебную папку приложения. Благодаря этому Video Studio не зависит от
//! отдельных папок «TikTok Uploader» и «YouTube Shorts Uploader», а процессы
//! Python запускаются через `pythonw.exe` — без окна командной строки.

use std::{
    fs,
    path::{Path, PathBuf},
};

const TIKTOK_FOLDER: &str = "TikTok Uploader";
const YOUTUBE_FOLDER: &str = "YouTube Shorts Uploader";

const TIKTOK_FILES: &[(&str, &str)] = &[
    ("main.py", include_str!("../TikTok Uploader/main.py")),
    (
        "studio_uploader.py",
        include_str!("../TikTok Uploader/studio_uploader.py"),
    ),
    (
        "tiktok_login.py",
        include_str!("../TikTok Uploader/tiktok_login.py"),
    ),
];

const YOUTUBE_FILES: &[(&str, &str)] = &[
    (
        "main.py",
        include_str!("../YouTube Shorts Uploader/main.py"),
    ),
    (
        "youtube_uploader.py",
        include_str!("../YouTube Shorts Uploader/youtube_uploader.py"),
    ),
];

fn files_for(folder: &str) -> Option<&'static [(&'static str, &'static str)]> {
    match folder {
        TIKTOK_FOLDER => Some(TIKTOK_FILES),
        YOUTUBE_FOLDER => Some(YOUTUBE_FILES),
        _ => None,
    }
}

/// Папка со встроенными загрузчиками: `%LOCALAPPDATA%\VideoStudio\uploaders`.
fn root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("VideoStudio")
        .join("uploaders")
}

/// Распаковывает скрипты загрузчика и возвращает папку для запуска.
/// Содержимое обновляется, если встроенная версия отличается от файла на
/// диске, поэтому обновление приложения подхватывает новые скрипты.
pub fn prepare(folder: &str) -> Result<PathBuf, String> {
    prepare_in(&root(), folder)
}

fn prepare_in(base: &Path, folder: &str) -> Result<PathBuf, String> {
    let files =
        files_for(folder).ok_or_else(|| format!("Неизвестный встроенный загрузчик: «{folder}»"))?;
    let directory = base.join(folder);
    fs::create_dir_all(&directory).map_err(|error| {
        format!(
            "Не удалось подготовить встроенный загрузчик «{folder}» ({}): {error}",
            directory.display()
        )
    })?;
    for (name, contents) in files {
        let path = directory.join(name);
        let current = fs::read(&path).ok();
        if current.as_deref() != Some(contents.as_bytes()) {
            fs::write(&path, contents).map_err(|error| {
                format!(
                    "Не удалось записать встроенный загрузчик «{folder}» ({}): {error}",
                    path.display()
                )
            })?;
        }
    }
    if folder == TIKTOK_FOLDER {
        copy_legacy_cookies(&directory);
    }
    Ok(directory)
}

/// Переносит сохранённый вход TikTok из прежней папки загрузчика, чтобы
/// после встраивания не пришлось входить в аккаунт заново.
fn copy_legacy_cookies(destination: &Path) {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(executable) = std::env::current_exe() {
        if let Some(parent) = executable.parent() {
            roots.extend(parent.ancestors().map(Path::to_path_buf));
        }
    }
    roots.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local_app_data).join("TikTokUploader"));
    }
    for root in roots {
        for source_dir in [
            root.join(TIKTOK_FOLDER),
            root.join("uploaders").join(TIKTOK_FOLDER),
        ] {
            for name in ["cookies.json", "cookies.txt"] {
                let source = source_dir.join(name);
                let target = destination.join(name);
                if source.is_file() && !target.exists() {
                    let _ = fs::copy(&source, &target);
                }
            }
        }
    }
}

/// Ищет `pythonw.exe` с установленным Playwright. Сначала используются
/// виртуальные окружения прежних загрузчиков, затем системный Python.
pub fn python(folder: &str) -> PathBuf {
    if let Some(override_path) = std::env::var_os("VIDEO_STUDIO_PYTHONW") {
        let path = PathBuf::from(override_path);
        if path.is_file() {
            return path;
        }
    }

    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    if let Some(base) = &local_app_data {
        let app = match folder {
            TIKTOK_FOLDER => "TikTokUploader",
            YOUTUBE_FOLDER => "YouTubeShortsUploader",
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

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(executable) = std::env::current_exe() {
        if let Some(parent) = executable.parent() {
            roots.extend(parent.ancestors().map(Path::to_path_buf));
        }
    }
    roots.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    for root in roots {
        for directory in [
            root.join(folder),
            root.join("uploaders").join(folder),
            root.join("venv"),
            root.join(".venv"),
        ] {
            let candidate = directory.join("Scripts").join("pythonw.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
    }

    PathBuf::from("pythonw")
}

#[cfg(test)]
mod tests {
    use super::{files_for, prepare_in, TIKTOK_FILES, YOUTUBE_FILES};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn bundles_both_uploaders_with_entry_points() {
        assert!(TIKTOK_FILES
            .iter()
            .any(|(name, contents)| *name == "main.py" && !contents.is_empty()));
        assert!(YOUTUBE_FILES
            .iter()
            .any(|(name, contents)| *name == "main.py" && !contents.is_empty()));
        assert!(files_for("TikTok Uploader").is_some());
        assert!(files_for("YouTube Shorts Uploader").is_some());
        assert!(files_for("unknown").is_none());
    }

    #[test]
    fn extracts_embedded_scripts_and_refreshes_them() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let base =
            std::env::temp_dir().join(format!("vs-uploaders-{}-{stamp}", std::process::id()));
        let directory = prepare_in(&base, "YouTube Shorts Uploader").unwrap();
        assert!(directory.join("main.py").is_file());
        assert!(directory.join("youtube_uploader.py").is_file());

        let main = directory.join("main.py");
        std::fs::write(&main, "broken").unwrap();
        prepare_in(&base, "YouTube Shorts Uploader").unwrap();
        let contents = std::fs::read_to_string(&main).unwrap();
        assert!(contents.contains("def main"));

        let _ = std::fs::remove_dir_all(&base);
    }
}
