//! Рендер квадратного ролика «Залипалки» во временный mp4.
//! Кадры рисуются программно и отправляются в FFmpeg через stdin.

use super::render::Renderer;
use super::sim::{background_tint, Kind, Params, Sim, SQUARE_VIEW_TOP};
use crate::process::hidden_command;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;

/// Одно проигрывание сцены: свои настройки, своё зерно и своя длительность.
pub struct RunSpec {
    pub kind: Kind,
    pub params: Params,
    pub palette: usize,
    pub seed: u64,
    pub seconds: f64,
}

const MIN_RUN_SECS: f64 = 0.02;
/// Длительность затухания между склейками повторов (как у авто-перезапуска).
const FADE_SECS: f32 = 0.32;

/// Синхронно рендерит квадратный ролик заданной длительности.
pub fn render_clip(
    out_path: &Path,
    kind: Kind,
    params: Params,
    palette: usize,
    size: u32,
    fps: u32,
    seconds: f64,
    on_progress: &mut dyn FnMut(f32),
) -> Result<(), String> {
    let run = RunSpec {
        kind,
        params,
        palette,
        seed: 0,
        seconds,
    };
    render_clip_runs(out_path, &[run], size, fps, on_progress)
}

/// Рендерит ролик как последовательность независимых проигрываний.
/// Каждое проигрывание стартует с нуля, поэтому повторы могут полностью
/// отличаться друг от друга — вплоть до пресета и палитры.
pub fn render_clip_runs(
    out_path: &Path,
    runs: &[RunSpec],
    size: u32,
    fps: u32,
    on_progress: &mut dyn FnMut(f32),
) -> Result<(), String> {
    if size == 0 || size % 2 != 0 {
        return Err("Размер залипалки должен быть чётным".to_owned());
    }
    let fps = fps.clamp(1, 120);
    let runs: Vec<&RunSpec> = runs
        .iter()
        .filter(|run| run.seconds >= MIN_RUN_SECS)
        .collect();
    let runs = if runs.is_empty() {
        return Err("Не задано ни одного проигрывания залипалки".to_owned());
    } else {
        runs
    };

    // Кадры считаем по накопленному времени, чтобы суммарная длительность
    // ролика точно совпала с длительностью нарезки.
    let total_seconds = runs
        .iter()
        .map(|run| run.seconds)
        .sum::<f64>()
        .max(MIN_RUN_SECS);
    let total = ((total_seconds * fps as f64).ceil() as u64).clamp(1, u32::MAX as u64) as u32;
    let mut frames_per_run = Vec::with_capacity(runs.len());
    let mut produced = 0u32;
    let mut elapsed = 0.0f64;
    for (index, run) in runs.iter().enumerate() {
        elapsed += run.seconds;
        let boundary = if index + 1 == runs.len() {
            total
        } else {
            ((elapsed * fps as f64).round() as u32).clamp(produced, total)
        };
        frames_per_run.push(boundary - produced);
        produced = boundary;
    }

    if let Some(dir) = out_path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("Не удалось создать папку залипалки: {error}"))?;
    }

    let mut rgba = vec![0u8; size as usize * size as usize * 4];

    let mut child = hidden_command("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pixel_format",
            "rgba",
            "-video_size",
            &format!("{size}x{size}"),
            "-framerate",
            &fps.to_string(),
            "-i",
            "pipe:0",
            "-an",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "18",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(out_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Не удалось запустить FFmpeg для залипалки: {error}"))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Не удалось открыть поток FFmpeg для залипалки".to_owned())?;

    let mut error = None;
    let mut frame = 0u32;
    let mut finished = false;
    for (index, run) in runs.iter().enumerate() {
        let run_frames = frames_per_run[index];
        if run_frames == 0 {
            continue;
        }
        // Авто-перезапуск внутри проигрывания не нужен: границы задаёт
        // расписание, а затухание включаем вручную.
        let mut params = run.params;
        params.restart_secs = u32::MAX / 2;
        let mut sim = Sim::with_seed(run.kind, params, run.palette, None, run.seed);
        if index > 0 {
            sim.begin_fade_in();
        }
        let mut renderer = Renderer::new_cropped(
            size as usize,
            size as usize,
            background_tint(run.kind, run.palette),
            SQUARE_VIEW_TOP,
        );
        let fade_out_at = if index + 1 < runs.len() {
            run_frames as f32 - FADE_SECS * fps as f32
        } else {
            f32::INFINITY
        };
        for local in 0..run_frames {
            if local as f32 >= fade_out_at {
                sim.begin_fade_out();
            }
            renderer.begin(params.trail);
            sim.draw(&mut renderer);
            renderer.to_rgba(&mut rgba);
            if let Err(write_error) = stdin.write_all(&rgba) {
                error = Some(format!("Ошибка записи кадров залипалки: {write_error}"));
                break;
            }
            frame += 1;
            on_progress(frame as f32 / total as f32);
            sim.step(1.0 / fps as f32);
        }
        if error.is_some() {
            break;
        }
        if frame >= total {
            finished = true;
            break;
        }
    }
    // Если из-за округления не хватило пары кадров — добиваем последним.
    if error.is_none() && !finished && frame < total {
        let run = runs.last().unwrap();
        let mut params = run.params;
        params.restart_secs = u32::MAX / 2;
        let mut sim = Sim::with_seed(run.kind, params, run.palette, None, run.seed);
        sim.begin_fade_in();
        let mut renderer = Renderer::new_cropped(
            size as usize,
            size as usize,
            background_tint(run.kind, run.palette),
            SQUARE_VIEW_TOP,
        );
        while frame < total {
            renderer.begin(params.trail);
            sim.draw(&mut renderer);
            renderer.to_rgba(&mut rgba);
            if let Err(write_error) = stdin.write_all(&rgba) {
                error = Some(format!("Ошибка записи кадров залипалки: {write_error}"));
                break;
            }
            frame += 1;
            on_progress(frame as f32 / total as f32);
            sim.step(1.0 / fps as f32);
        }
    }
    drop(stdin);

    if let Some(error) = error {
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(out_path);
        return Err(error);
    }

    let output = child
        .wait_with_output()
        .map_err(|error| format!("Не удалось дождаться FFmpeg залипалки: {error}"))?;
    if !output.status.success() {
        let _ = std::fs::remove_file(out_path);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "FFmpeg не смог собрать залипалку: {}",
            stderr.trim()
        ));
    }
    on_progress(1.0);
    Ok(())
}
