use eframe::egui::{self, Align, Color32, Layout, RichText, Stroke, Vec2};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

const BG: Color32 = Color32::from_rgb(15, 18, 24);
const PANEL: Color32 = Color32::from_rgb(23, 27, 35);
const PANEL_LIGHT: Color32 = Color32::from_rgb(31, 37, 47);
const ACCENT: Color32 = Color32::from_rgb(116, 92, 255);
const TEXT: Color32 = Color32::from_rgb(235, 239, 247);
const MUTED: Color32 = Color32::from_rgb(145, 155, 173);
const INPUT_TEXT: Color32 = Color32::from_rgb(24, 27, 33);
const INPUT_HINT: Color32 = Color32::from_rgb(95, 101, 112);
const PREVIEW_FRAME_WIDTH: usize = 270;
const PREVIEW_FRAME_HEIGHT: usize = 480;
const PREVIEW_TEXT_LINE_LIMIT: usize = 15;
const HEADER_TEXT_LIMIT: usize = 60;
const FOOTER_TEXT_LIMIT: usize = 15;

#[derive(Clone, Copy, PartialEq)]
enum BackgroundMode {
    Blur,
    Black,
}

#[derive(Clone)]
struct JobConfig {
    input: PathBuf,
    banner: Option<PathBuf>,
    output: PathBuf,
    parts: usize,
    background: BackgroundMode,
    speed: f32,
    header: String,
    footer: String,
    text_color: Color32,
    text_outline_color: Color32,
    text_outline: bool,
    subtitle_color: Color32,
    subtitle_outline_color: Color32,
    subtitle_outline: bool,
    subtitles: Option<PathBuf>,
    whisper: Option<(PathBuf, PathBuf)>,
}

#[derive(Clone, Copy)]
struct TextStyle {
    color: Color32,
    outline_color: Color32,
    outline: bool,
}

struct App {
    video_path: String,
    banner_path: String,
    output_folder: String,
    subtitle_path: String,
    whisper_exe: String,
    whisper_model: String,
    parts: usize,
    background: BackgroundMode,
    speed: f32,
    header: String,
    footer: String,
    text_color: Color32,
    text_outline_color: Color32,
    text_outline: bool,
    use_subtitles: bool,
    auto_subtitles: bool,
    subtitle_color: Color32,
    subtitle_outline_color: Color32,
    subtitle_outline: bool,
    running: bool,
    progress: f32,
    logo: egui::TextureHandle,
    preview_texture: Option<egui::TextureHandle>,
    preview_blur_texture: Option<egui::TextureHandle>,
    banner_preview_texture: Option<egui::TextureHandle>,
    banner_source_size: Option<Vec2>,
    preview_generation: u64,
    banner_preview_generation: u64,
    preview_loading: bool,
    color_picker_position: Option<egui::Pos2>,
    log_message: String,
    receiver: Option<Receiver<WorkerMessage>>,
    sender: Sender<WorkerMessage>,
}

enum WorkerMessage {
    Log(String),
    Progress(f32),
    Finished(Result<PathBuf, String>),
    PreviewReady(u64, Result<PreviewFrame, String>),
    BannerPreviewReady(u64, Result<BannerPreviewFrame, String>),
}

struct PreviewFrame {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    blurred_screen: Option<Vec<u8>>,
}

struct BannerPreviewFrame {
    width: usize,
    height: usize,
    source_width: usize,
    source_height: usize,
    rgba: Vec<u8>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        set_theme(&cc.egui_ctx);
        let icon = load_icon();
        let logo_image = egui::ColorImage::from_rgba_unmultiplied(
            [icon.width as usize, icon.height as usize],
            &icon.rgba,
        );
        let logo = cc.egui_ctx.load_texture(
            "frame-studio-icon",
            logo_image,
            egui::TextureOptions::LINEAR,
        );
        let (sender, receiver) = mpsc::channel();
        let media_tools_available = tool_exists("ffmpeg") && tool_exists("ffprobe");
        Self {
            video_path: String::new(),
            banner_path: String::new(),
            output_folder: String::new(),
            subtitle_path: String::new(),
            whisper_exe: String::new(),
            whisper_model: String::new(),
            parts: 1,
            background: BackgroundMode::Blur,
            speed: 1.0,
            header: String::new(),
            footer: String::new(),
            text_color: Color32::WHITE,
            text_outline_color: Color32::BLACK,
            text_outline: true,
            use_subtitles: false,
            auto_subtitles: false,
            subtitle_color: Color32::WHITE,
            subtitle_outline_color: Color32::BLACK,
            subtitle_outline: true,
            running: false,
            progress: 0.0,
            log_message: if media_tools_available {
                "Студия готова к работе.".into()
            } else {
                "Установите FFmpeg и добавьте ffmpeg/ffprobe в PATH.".into()
            },
            logo,
            preview_texture: None,
            preview_blur_texture: None,
            banner_preview_texture: None,
            banner_source_size: None,
            preview_generation: 0,
            banner_preview_generation: 0,
            preview_loading: false,
            color_picker_position: None,
            receiver: Some(receiver),
            sender,
        }
    }

    fn choose_file(&mut self, kind: &str) {
        let dialog = rfd::FileDialog::new();
        let selected = match kind {
            "video" => dialog
                .add_filter("Видеофайлы", &["mp4", "mov", "mkv", "avi", "webm"])
                .pick_file(),
            "banner" => dialog
                .add_filter("Медиафайлы", &["mov", "mp4", "gif", "png", "jpg", "jpeg"])
                .pick_file(),
            "subtitle" => dialog
                .add_filter("Субтитры", &["srt", "ass", "ssa"])
                .pick_file(),
            _ => None,
        };
        if let Some(path) = selected {
            match kind {
                "video" => {
                    self.video_path = path.to_string_lossy().into_owned();
                    self.preview_generation = self.preview_generation.wrapping_add(1);
                    self.preview_texture = None;
                    self.preview_blur_texture = None;
                    self.preview_loading = true;
                    let generation = self.preview_generation;
                    let tx = self.sender.clone();
                    thread::spawn(move || {
                        let result = extract_preview_frame(&path);
                        let _ = tx.send(WorkerMessage::PreviewReady(generation, result));
                    });
                }
                "banner" => {
                    self.banner_path = path.to_string_lossy().into_owned();
                    self.load_banner_preview(path);
                }
                "subtitle" => self.subtitle_path = path.to_string_lossy().into_owned(),
                _ => {}
            }
        }
    }

    fn choose_folder(&mut self) {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            self.output_folder = path.to_string_lossy().into_owned();
        }
    }

    fn choose_whisper(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("whisper.cpp executable", &["exe"])
            .pick_file()
        {
            self.whisper_exe = path.to_string_lossy().into_owned();
        }
    }

    fn choose_model(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Whisper model", &["bin", "gguf"])
            .pick_file()
        {
            self.whisper_model = path.to_string_lossy().into_owned();
        }
    }

    fn clear_video_preview(&mut self) {
        self.preview_generation = self.preview_generation.wrapping_add(1);
        self.preview_texture = None;
        self.preview_blur_texture = None;
        self.preview_loading = false;
    }

    fn load_banner_preview(&mut self, path: PathBuf) {
        self.banner_preview_generation = self.banner_preview_generation.wrapping_add(1);
        self.banner_preview_texture = None;
        self.banner_source_size = None;
        let generation = self.banner_preview_generation;
        let tx = self.sender.clone();
        thread::spawn(move || {
            let result = extract_banner_preview_frame(&path);
            let _ = tx.send(WorkerMessage::BannerPreviewReady(generation, result));
        });
    }

    fn clear_banner_preview(&mut self) {
        self.banner_preview_generation = self.banner_preview_generation.wrapping_add(1);
        self.banner_preview_texture = None;
        self.banner_source_size = None;
    }

    fn start(&mut self) {
        let input = PathBuf::from(self.video_path.trim());
        let output_dir = PathBuf::from(self.output_folder.trim());
        if !input.is_file() {
            self.set_log_message("Выберите существующий видеофайл");
            return;
        }
        if !tool_exists("ffmpeg") || !tool_exists("ffprobe") {
            self.set_log_message("Не найдены FFmpeg/FFprobe в PATH");
            return;
        }
        if !output_dir.is_dir() {
            self.set_log_message("Выберите существующую папку сохранения");
            return;
        }
        if self.use_subtitles
            && self.auto_subtitles
            && (!Path::new(&self.whisper_exe).is_file()
                || !Path::new(&self.whisper_model).is_file())
        {
            self.set_log_message("Укажите whisper-cli и файл модели");
            return;
        }
        if self.use_subtitles && !self.auto_subtitles && !Path::new(&self.subtitle_path).is_file() {
            self.set_log_message("Выберите файл субтитров SRT/ASS");
            return;
        }

        let config = JobConfig {
            input,
            banner: if self.banner_path.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(self.banner_path.trim()))
            },
            output: output_dir,
            parts: self.parts.clamp(1, 100),
            background: self.background,
            speed: self.speed,
            header: self.header.trim().to_owned(),
            footer: self.footer.trim().to_owned(),
            text_color: self.text_color,
            text_outline_color: self.text_outline_color,
            text_outline: self.text_outline,
            subtitles: if self.use_subtitles && !self.auto_subtitles {
                Some(PathBuf::from(self.subtitle_path.trim()))
            } else {
                None
            },
            whisper: if self.use_subtitles && self.auto_subtitles {
                Some((
                    PathBuf::from(self.whisper_exe.trim()),
                    PathBuf::from(self.whisper_model.trim()),
                ))
            } else {
                None
            },
            subtitle_color: self.subtitle_color,
            subtitle_outline_color: self.subtitle_outline_color,
            subtitle_outline: self.subtitle_outline,
        };
        self.running = true;
        self.progress = 0.0;
        self.set_log_message("Начинаю обработку видео.");
        let tx = self.sender.clone();
        thread::spawn(move || {
            let result = process_video(config, &tx);
            let _ = tx.send(WorkerMessage::Finished(result));
        });
    }

    fn poll_worker(&mut self, ctx: &egui::Context) {
        let mut messages = Vec::new();
        if let Some(rx) = &self.receiver {
            while let Ok(message) = rx.try_recv() {
                messages.push(message);
            }
        }
        for message in messages {
            match message {
                WorkerMessage::Log(line) => {
                    self.set_log_message(line);
                }
                WorkerMessage::Progress(value) => self.progress = value.clamp(0.0, 1.0),
                WorkerMessage::Finished(result) => {
                    self.running = false;
                    match result {
                        Ok(path) => {
                            self.progress = 1.0;
                            self.set_log_message(format!("Результат сохранён: {}", path.display()));
                        }
                        Err(error) => {
                            self.set_log_message(format!("Ошибка: {error}"));
                        }
                    }
                }
                WorkerMessage::PreviewReady(generation, result)
                    if generation == self.preview_generation =>
                {
                    self.preview_loading = false;
                    match result {
                        Ok(frame) => {
                            let image = egui::ColorImage::from_rgba_unmultiplied(
                                [frame.width, frame.height],
                                &frame.rgba,
                            );
                            self.preview_texture = Some(ctx.load_texture(
                                "video-preview",
                                image,
                                egui::TextureOptions::LINEAR,
                            ));
                            self.preview_blur_texture = frame.blurred_screen.map(|rgba| {
                                ctx.load_texture(
                                    "video-preview-blurred-background",
                                    egui::ColorImage::from_rgba_unmultiplied(
                                        [PREVIEW_FRAME_WIDTH, PREVIEW_FRAME_HEIGHT],
                                        &rgba,
                                    ),
                                    egui::TextureOptions::LINEAR,
                                )
                            });
                        }
                        Err(_) => {
                            self.set_log_message("Не удалось создать превью.");
                        }
                    }
                }
                WorkerMessage::PreviewReady(_, _) => {}
                WorkerMessage::BannerPreviewReady(generation, result)
                    if generation == self.banner_preview_generation =>
                {
                    match result {
                        Ok(frame) => {
                            let image = egui::ColorImage::from_rgba_unmultiplied(
                                [frame.width, frame.height],
                                &frame.rgba,
                            );
                            self.banner_source_size = Some(Vec2::new(
                                frame.source_width as f32,
                                frame.source_height as f32,
                            ));
                            self.banner_preview_texture = Some(ctx.load_texture(
                                "banner-preview",
                                image,
                                egui::TextureOptions::LINEAR,
                            ));
                        }
                        Err(_) => {
                            self.set_log_message("Не удалось создать превью баннера.");
                        }
                    }
                }
                WorkerMessage::BannerPreviewReady(_, _) => {}
            }
        }
    }

    fn draw_main(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add(egui::Image::new((self.logo.id(), Vec2::splat(44.0))));
            ui.add_space(12.0);
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Video Studio")
                        .size(28.0)
                        .strong()
                        .color(TEXT),
                );
                ui.label(
                    RichText::new("Подготовьте ролик для вертикальных платформ")
                        .size(12.0)
                        .color(MUTED),
                );
            });
        });
        ui.add_space(16.0);

        let available = ui.available_width();
        let left_width = (available * 0.58).clamp(360.0, 620.0);
        let right_width = (available - left_width - 12.0).clamp(280.0, 460.0);
        let content_width = left_width + right_width + 12.0;
        let horizontal_offset = ((available - content_width) * 0.5).max(0.0);
        let mut settings_bottom = 0.0;
        let mut subtitle_top = 0.0;
        let mut color_picker_position = None;
        ui.horizontal_top(|ui| {
            ui.add_space(horizontal_offset);
            ui.allocate_ui_with_layout(
                Vec2::new(left_width, ui.available_height()),
                Layout::top_down(Align::Min),
                |ui| {
                    card(ui, |ui| self.draw_media_card(ui));
                    ui.add_space(10.0);
                    let settings = card(ui, |ui| self.draw_settings_card(ui));
                    settings_bottom = settings.bottom();
                    ui.add_space(10.0);
                    subtitle_top = card(ui, |ui| self.draw_subtitle_card(ui)).top();
                },
            );
            ui.add_space(12.0);
            ui.allocate_ui_with_layout(
                Vec2::new(right_width, ui.available_height()),
                Layout::top_down(Align::Min),
                |ui| {
                    card(ui, |ui| self.draw_preview_card(ui));
                    ui.add_space(10.0);
                    card(ui, |ui| self.draw_queue_card(ui));
                    ui.add_space(10.0);
                    let log_height = (settings_bottom - ui.cursor().min.y).max(0.0);
                    let log_rect =
                        card_with_min_height(ui, log_height, |ui| self.draw_log_card(ui));
                    color_picker_position = Some(egui::pos2(log_rect.left(), subtitle_top));
                },
            );
        });
        self.color_picker_position = color_picker_position;
    }

    fn draw_media_card(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "", "Медиафайлы", "Исходник, баннер и папка результата");
        ui.add_space(10.0);
        let (choose_video, video_path_changed) = path_input(
            ui,
            "Исходное видео",
            &mut self.video_path,
            "Выбрать видео…",
            "Обзор",
        );
        if video_path_changed && self.video_path.trim().is_empty() {
            self.clear_video_preview();
        }
        if choose_video {
            self.choose_file("video");
        }
        ui.add_space(12.0);
        let (choose_banner, banner_path_changed) = path_input(
            ui,
            "Баннер",
            &mut self.banner_path,
            "Добавить баннер…",
            "Обзор",
        );
        if choose_banner {
            self.choose_file("banner");
        } else if banner_path_changed {
            let path = self.banner_path.trim();
            if path.is_empty() {
                self.clear_banner_preview();
            } else if Path::new(path).is_file() {
                self.load_banner_preview(PathBuf::from(path));
            } else {
                self.clear_banner_preview();
            }
        }
        ui.add_space(12.0);
        if path_input(
            ui,
            "Папка экспорта",
            &mut self.output_folder,
            "Выбрать папку…",
            "Обзор",
        )
        .0
        {
            self.choose_folder();
        }
    }

    fn draw_settings_card(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "", "Обработка", "Формат, нарезка и оформление");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Количество частей").size(11.0).color(MUTED));
            ui.scope(|ui| {
                let visuals = ui.visuals_mut();
                visuals.widgets.inactive.bg_fill = Color32::WHITE;
                visuals.widgets.inactive.weak_bg_fill = Color32::WHITE;
                visuals.widgets.hovered.bg_fill = Color32::WHITE;
                visuals.widgets.hovered.weak_bg_fill = Color32::WHITE;
                visuals.widgets.active.bg_fill = Color32::WHITE;
                visuals.widgets.active.weak_bg_fill = Color32::WHITE;
                visuals.widgets.open.bg_fill = Color32::WHITE;
                visuals.widgets.open.weak_bg_fill = Color32::WHITE;
                ui.add(egui::DragValue::new(&mut self.parts).range(1..=100));
            });
            ui.label(
                RichText::new(if self.parts == 1 {
                    "Без нарезки"
                } else {
                    "Частей на выходе"
                })
                .size(10.0)
                .color(MUTED),
            );
        });
        let color_picker_position = self.color_picker_position;
        ui.add_space(8.0);
        ui.label(
            RichText::new("Цвет фона")
                .size(11.0)
                .color(MUTED),
        );
        ui.horizontal(|ui| {
            selectable_chip(ui, &mut self.background, BackgroundMode::Blur, "Размытие");
            selectable_chip(ui, &mut self.background, BackgroundMode::Black, "Чёрный");
        });
        ui.add_space(8.0);
        let speed_value_width = 32.0;
        let speed_label_width = ui.fonts(|fonts| {
            fonts
                .layout_no_wrap(
                    "Скорость".to_owned(),
                    egui::FontId::proportional(11.0),
                    MUTED,
                )
                .size()
                .x
        });
        let item_spacing = ui.spacing().item_spacing.x;
        let slider_width =
            (ui.available_width() - speed_label_width - speed_value_width - item_spacing * 2.0)
                .max(100.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Скорость").size(11.0).color(MUTED));
            ui.add_sized(
                Vec2::new(speed_value_width, 30.0),
                egui::Label::new(
                    RichText::new(format!("{:.0}×", self.speed))
                        .color(TEXT)
                        .strong(),
                ),
            );
            ui.scope(|ui| {
                ui.spacing_mut().slider_width = slider_width;
                ui.add(
                    egui::Slider::new(&mut self.speed, 1.0..=5.0)
                        .step_by(1.0)
                        .show_value(false),
                );
            });
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Заголовок").size(11.0).color(MUTED));
            ui.add(
                egui::TextEdit::singleline(&mut self.header)
                    .char_limit(HEADER_TEXT_LIMIT)
                    .hint_text(RichText::new("Текст сверху…").color(INPUT_HINT))
                    .text_color(INPUT_TEXT)
                    .desired_width(f32::INFINITY),
            );
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Подвал").size(11.0).color(MUTED));
            ui.add(
                egui::TextEdit::singleline(&mut self.footer)
                    .char_limit(FOOTER_TEXT_LIMIT)
                    .hint_text(RichText::new("Текст снизу…").color(INPUT_HINT))
                    .text_color(INPUT_TEXT)
                    .desired_width(f32::INFINITY),
            );
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Цвет текста").size(11.0).color(MUTED));
            color_field(ui, &mut self.text_color, color_picker_position);
            ui.checkbox(&mut self.text_outline, RichText::new("Обводка").color(TEXT));
            ui.label(RichText::new("Цвет обводки").size(11.0).color(MUTED));
            color_field(ui, &mut self.text_outline_color, color_picker_position);
        });
    }

    fn draw_subtitle_card(&mut self, ui: &mut egui::Ui) {
        let color_picker_position = self.color_picker_position;
        ui.horizontal(|ui| {
            section_title(
                ui,
                "",
                "Субтитры",
                "Файл SRT/ASS или автоматическое распознавание",
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.checkbox(
                    &mut self.use_subtitles,
                    RichText::new("Добавить").color(TEXT),
                );
            });
        });
        if self.use_subtitles {
            ui.horizontal(|ui| {
                ui.radio_value(
                    &mut self.auto_subtitles,
                    false,
                    RichText::new("Мой файл").color(TEXT),
                );
                ui.radio_value(
                    &mut self.auto_subtitles,
                    true,
                    RichText::new("Распознать речь").color(TEXT),
                );
            });
            if self.auto_subtitles {
                if path_picker_row(ui, &mut self.whisper_exe, "Путь к whisper-cli.exe…", "Обзор")
                {
                    self.choose_whisper();
                }
                ui.add_space(6.0);
                if path_picker_row(
                    ui,
                    &mut self.whisper_model,
                    "Путь к модели Whisper…",
                    "Обзор",
                ) {
                    self.choose_model();
                }
            } else {
                if path_picker_row(ui, &mut self.subtitle_path, "Файл .srt или .ass…", "Обзор")
                {
                    self.choose_file("subtitle");
                }
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new("Цвет субтитров").size(11.0).color(MUTED));
                color_field(ui, &mut self.subtitle_color, color_picker_position);
                ui.checkbox(
                    &mut self.subtitle_outline,
                    RichText::new("Обводка").color(TEXT),
                );
                ui.label(RichText::new("Цвет обводки").size(11.0).color(MUTED));
                color_field(ui, &mut self.subtitle_outline_color, color_picker_position);
            });
        }
    }

    fn draw_preview_card(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "", "Предпросмотр", "Вертикальный формат · 9:16");
        ui.add_space(10.0);
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 218.0), egui::Sense::hover());
        ui.painter()
            .rect_filled(rect, 14.0, Color32::from_rgb(12, 14, 19));
        let preview_scale = 204.0 / 224.0;
        let preview = egui::Rect::from_center_size(
            rect.center(),
            Vec2::new(128.0 * preview_scale, 224.0 * preview_scale),
        );
        ui.painter()
            .rect_filled(preview, 13.0, Color32::from_rgb(70, 75, 85));
        let frame_width = 5.0 * preview_scale;
        let screen = preview.shrink(frame_width);
        let screen_rounding = 9.0 * preview_scale;
        ui.painter()
            .rect_filled(screen, screen_rounding, Color32::BLACK);
        let blur_preview = if self.background == BackgroundMode::Blur {
            self.preview_blur_texture.as_ref()
        } else {
            None
        };
        let preview_content = if let Some(texture) = blur_preview {
            let image_size = texture.size_vec2();
            let image_aspect = image_size.x / image_size.y;
            let preview_aspect = preview.width() / preview.height();
            let visible_height = (image_aspect / preview_aspect).min(1.0);
            let uv = egui::Rect::from_min_max(
                egui::pos2(0.0, (1.0 - visible_height) * 0.5),
                egui::pos2(1.0, (1.0 + visible_height) * 0.5),
            );
            Some((texture, preview, uv))
        } else if let Some(texture) = &self.preview_texture {
            let image_size = texture.size_vec2();
            let horizontal = image_size.x > image_size.y;
            let (image_rect, uv) = if horizontal {
                let fit_scale =
                    (preview.width() / image_size.x).min(preview.height() / image_size.y);
                let size = image_size * fit_scale;
                (
                    egui::Rect::from_center_size(preview.center(), size),
                    egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                )
            } else {
                let image_aspect = image_size.x / image_size.y;
                let preview_aspect = preview.width() / preview.height();
                let (uv_min, uv_max) = if image_aspect > preview_aspect {
                    let visible_width = preview_aspect / image_aspect;
                    (
                        egui::pos2((1.0 - visible_width) * 0.5, 0.0),
                        egui::pos2((1.0 + visible_width) * 0.5, 1.0),
                    )
                } else {
                    let visible_height = image_aspect / preview_aspect;
                    (
                        egui::pos2(0.0, (1.0 - visible_height) * 0.5),
                        egui::pos2(1.0, (1.0 + visible_height) * 0.5),
                    )
                };
                (preview, egui::Rect::from_min_max(uv_min, uv_max))
            };
            Some((texture, image_rect, uv))
        } else {
            None
        };
        if let Some((texture, image_rect, uv)) = preview_content {
            paint_clipped_texture(ui, texture, image_rect, uv, screen, 0.0);
        } else {
            let icon_color = Color32::from_rgb(122, 132, 151);
            ui.painter().circle_filled(
                egui::pos2(screen.center().x, screen.center().y - 14.0 * preview_scale),
                12.0 * preview_scale,
                icon_color,
            );
            ui.painter().rect_filled(
                egui::Rect::from_center_size(
                    egui::pos2(screen.center().x, screen.center().y + 20.0 * preview_scale),
                    Vec2::new(44.0 * preview_scale, 32.0 * preview_scale),
                ),
                16.0 * preview_scale,
                icon_color,
            );
        }
        let banner_rect = self.banner_source_size.map(|source_size| {
            let banner_size = source_size * (preview.width() / 1080.0);
            egui::Rect::from_min_size(
                egui::pos2(
                    preview.center().x - banner_size.x * 0.5,
                    preview.bottom() - banner_size.y,
                ),
                banner_size,
            )
        });
        if let (Some(texture), Some(banner_rect)) =
            (self.banner_preview_texture.as_ref(), banner_rect)
        {
            paint_clipped_texture(
                ui,
                texture,
                banner_rect,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                screen,
                screen_rounding,
            );
        }
        let font_size = 9.0;
        let line_height = font_size * 1.2;
        let header_lines =
            wrap_preview_text(&self.header, PREVIEW_TEXT_LINE_LIMIT, HEADER_TEXT_LIMIT);
        for (index, line) in header_lines.iter().enumerate() {
            paint_preview_text(
                ui.painter(),
                egui::pos2(
                    preview.center().x,
                    screen.top() + 6.0 * preview_scale + (index as f32 + 0.5) * line_height,
                ),
                line,
                egui::FontId::proportional(font_size),
                self.text_color,
                self.text_outline.then_some(self.text_outline_color),
                preview_scale,
            );
        }
        let footer_lines =
            wrap_preview_text(&self.footer, PREVIEW_TEXT_LINE_LIMIT, FOOTER_TEXT_LIMIT);
        let footer_bottom = banner_rect
            .map(|rect| rect.top())
            .unwrap_or(screen.bottom())
            - 2.0 * preview_scale;
        for (index, line) in footer_lines.iter().enumerate() {
            let lines_below = footer_lines.len() - index - 1;
            paint_preview_text(
                ui.painter(),
                egui::pos2(
                    preview.center().x,
                    footer_bottom - (lines_below as f32 + 0.5) * line_height,
                ),
                line,
                egui::FontId::proportional(font_size),
                self.text_color,
                self.text_outline.then_some(self.text_outline_color),
                preview_scale,
            );
        }
        paint_phone_frame_overlay(
            ui,
            preview,
            screen,
            13.0,
            screen_rounding,
            Color32::from_rgb(70, 75, 85),
        );
    }

    fn draw_queue_card(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "", "Экспорт", "Обработка выполняется в фоне");
        ui.add_space(8.0);
        let progress = ui.add(
            egui::ProgressBar::new(self.progress)
                .desired_height(28.0)
                .fill(ACCENT)
                .animate(self.running),
        );
        paint_spaced_text(
            ui.painter(),
            progress.rect.center(),
            &format!("{:.0}%", self.progress * 100.0),
            egui::FontId::proportional(11.0),
            Color32::BLACK,
        );
        ui.add_space(8.0);
        ui.vertical_centered(|ui| {
            let button = egui::Button::new(
                RichText::new(if self.running {
                    "ОБРАБОТКА…"
                } else {
                    "▶   СОЗДАТЬ ВИДЕО"
                })
                .color(Color32::WHITE)
                .strong(),
            )
            .fill(ACCENT)
            .min_size(Vec2::new(172.0, 36.0));
            if ui.add_enabled(!self.running, button).clicked() {
                self.start();
            }
        });
    }

    fn draw_log_card(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "", "Журнал", "");
        ui.add_space(8.0);
        let status = lowercase_first_character(&self.log_message);
        ui.add(egui::Label::new(
            RichText::new(format!("Статус текущей сессии: {status}"))
                .size(10.0)
                .color(MUTED),
        )
        .truncate());
    }

    fn set_log_message(&mut self, message: impl Into<String>) {
        self.log_message = compact_log_message(&message.into());
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker(ctx);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(BG)
                    .inner_margin(egui::Margin::symmetric(32.0, 18.0)),
            )
            .show(ctx, |ui| {
                self.draw_main(ui);
            });
        if self.running || self.preview_loading {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}

fn set_theme(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "Rubik".to_owned(),
        egui::FontData::from_static(include_bytes!("../Rubik.ttf")).tweak(egui::FontTweak {
            scale: 1.1,
            ..Default::default()
        }),
    );
    if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        family.insert(0, "Rubik".to_owned());
    }
    if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
        family.insert(0, "Rubik".to_owned());
    }
    ctx.set_fonts(fonts);
    ctx.set_zoom_factor(1.1);

    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = Color32::WHITE;
    visuals.panel_fill = BG;
    visuals.extreme_bg_color = Color32::WHITE;
    visuals.faint_bg_color = PANEL_LIGHT;
    visuals.widgets.noninteractive.bg_fill = PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::NONE;
    visuals.text_cursor.stroke = Stroke::new(1.0_f32, Color32::BLACK);
    visuals.window_stroke = Stroke::NONE;
    for (state, fill) in [
        (&mut visuals.widgets.inactive, Color32::WHITE),
        (
            &mut visuals.widgets.hovered,
            Color32::from_rgb(239, 241, 245),
        ),
        (&mut visuals.widgets.active, Color32::WHITE),
        (&mut visuals.widgets.open, Color32::WHITE),
    ] {
        state.bg_fill = fill;
        state.bg_stroke = Stroke::NONE;
        state.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(25, 28, 35));
    }
    visuals.selection.bg_fill = Color32::from_rgb(225, 221, 255);
    visuals.override_text_color = None;
    visuals.window_rounding = egui::Rounding::same(12.0);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(10.0, 6.0);
    style.spacing.button_padding = Vec2::new(9.0, 5.0);
    style.spacing.interact_size = Vec2::new(34.0, 30.0);
    style.animation_time = 0.5;
    ctx.set_style(style);
}

fn load_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../icon.png"))
        .expect("The embedded icon.png must be a valid PNG")
}

fn compact_log_message(message: &str) -> String {
    let flattened = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = flattened.chars();
    let mut compact = chars.by_ref().take(180).collect::<String>();
    if chars.next().is_some() {
        compact.push('…');
    }
    compact
}

fn card(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) -> egui::Rect {
    card_with_min_height(ui, 0.0, content)
}

fn card_with_min_height(
    ui: &mut egui::Ui,
    min_height: f32,
    content: impl FnOnce(&mut egui::Ui),
) -> egui::Rect {
    let content_width = (ui.available_width() - 20.0).max(0.0);
    egui::Frame::none()
        .fill(PANEL)
        .rounding(egui::Rounding::same(12.0))
        .inner_margin(egui::Margin::same(10.0))
        .show(ui, |ui| {
            ui.set_width(content_width);
            if min_height > 0.0 {
                ui.set_min_height((min_height - 20.0).max(0.0));
            }
            content(ui);
        })
        .response
        .rect
}

fn section_title(ui: &mut egui::Ui, number: &str, title: &str, subtitle: &str) {
    ui.horizontal(|ui| {
        if !number.is_empty() {
            ui.label(RichText::new(number).size(10.0).strong().color(ACCENT));
        }
        ui.vertical(|ui| {
            if !title.is_empty() {
                ui.label(RichText::new(title).size(14.0).strong().color(TEXT));
            }
            if !subtitle.is_empty() {
                ui.label(RichText::new(subtitle).size(10.0).color(MUTED));
            }
        });
    });
}

fn path_input(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut String,
    hint: &str,
    button_label: &str,
) -> (bool, bool) {
    let mut clicked = false;
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(11.0).color(MUTED));
        let button_width = button_text_width(ui, "Обзор", egui::FontId::proportional(11.0)).max(
            button_text_width(ui, "Обзор", egui::FontId::proportional(11.0)),
        );
        let input_width =
            (ui.available_width() - button_width - ui.spacing().item_spacing.x).max(80.0);
        clicked = ui
            .add_sized(
                Vec2::new(button_width, ui.spacing().interact_size.y),
                egui::Button::new(RichText::new(button_label).size(11.0).color(INPUT_TEXT))
                    .fill(Color32::WHITE),
            )
            .clicked();
        changed = ui
            .add(
                egui::TextEdit::singleline(value)
                    .hint_text(RichText::new(hint).color(INPUT_HINT))
                    .text_color(INPUT_TEXT)
                    .desired_width(input_width),
            )
            .changed();
    });
    (clicked, changed)
}

fn path_picker_row(ui: &mut egui::Ui, value: &mut String, hint: &str, button_label: &str) -> bool {
    let button_width = button_text_width(
        ui,
        button_label,
        egui::TextStyle::Button.resolve(ui.style()),
    );
    let input_width = (ui.available_width() - button_width - ui.spacing().item_spacing.x).max(1.0);
    let mut clicked = false;
    ui.horizontal(|ui| {
        clicked = ui
            .add_sized(
                Vec2::new(button_width, ui.spacing().interact_size.y),
                egui::Button::new(RichText::new(button_label).color(INPUT_TEXT))
                    .fill(Color32::WHITE),
            )
            .clicked();
        ui.add(
            egui::TextEdit::singleline(value)
                .hint_text(RichText::new(hint).color(INPUT_HINT))
                .text_color(INPUT_TEXT)
                .desired_width(input_width),
        );
    });
    clicked
}

fn button_text_width(ui: &egui::Ui, text: &str, font: egui::FontId) -> f32 {
    let text_width = ui.fonts(|fonts| {
        fonts
            .layout_no_wrap(text.to_owned(), font, INPUT_TEXT)
            .size()
            .x
    });
    (text_width + ui.spacing().button_padding.x * 2.0).max(ui.spacing().interact_size.x)
}

fn color_field(ui: &mut egui::Ui, color: &mut Color32, popup_position: Option<egui::Pos2>) {
    let [red, green, blue, _] = color.to_srgba_unmultiplied();
    *color = Color32::from_rgb(red, green, blue);

    let popup_id = ui.auto_id_with("opaque-color-picker");
    let response = ui.add_sized(
        Vec2::new(24.0, 20.0),
        egui::Button::new("")
            .fill(*color)
            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(90, 96, 108)))
            .rounding(4.0),
    );
    if response.clicked() {
        ui.memory_mut(|memory| memory.toggle_popup(popup_id));
    }

    if ui.memory(|memory| memory.is_popup_open(popup_id)) {
        let popup_response = egui::Area::new(popup_id)
            .kind(egui::UiKind::Picker)
            .order(egui::Order::Foreground)
            .fixed_pos(popup_position.unwrap_or(response.rect.max))
            .show(ui.ctx(), |ui| {
                ui.spacing_mut().slider_width = 180.0;
                egui::Frame::popup(ui.style())
                    .stroke(Stroke::NONE)
                    .show(ui, |ui| {
                        let mut hsva = egui::ecolor::Hsva::from(*color);
                        let (rect, response) = ui.allocate_exact_size(
                            Vec2::new(180.0, 120.0),
                            egui::Sense::click_and_drag(),
                        );
                        paint_saturation_value_picker(ui, rect, hsva.h, hsva.s, hsva.v, *color);
                        if response.clicked() || response.dragged() {
                            if let Some(pointer) = response.interact_pointer_pos() {
                                hsva.s = ((pointer.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                                hsva.v = (1.0 - (pointer.y - rect.top()) / rect.height())
                                    .clamp(0.0, 1.0);
                            }
                        }

                        ui.add_space(6.0);
                        let (hue_rect, hue_response) = ui.allocate_exact_size(
                            Vec2::new(180.0, 14.0),
                            egui::Sense::click_and_drag(),
                        );
                        paint_hue_picker(ui, hue_rect, hsva.h, *color);
                        if hue_response.clicked() || hue_response.dragged() {
                            if let Some(pointer) = hue_response.interact_pointer_pos() {
                                hsva.h = ((pointer.x - hue_rect.left()) / hue_rect.width())
                                    .clamp(0.0, 1.0);
                            }
                        }
                        hsva.a = 1.0;
                        *color = Color32::from(hsva);
                    });
            })
            .response;
        if !response.clicked()
            && (ui.input(|input| input.key_pressed(egui::Key::Escape))
                || popup_response.clicked_elsewhere())
        {
            ui.memory_mut(|memory| memory.close_popup());
        }
    }
}

fn paint_saturation_value_picker(
    ui: &egui::Ui,
    rect: egui::Rect,
    hue: f32,
    saturation: f32,
    value: f32,
    selected_color: Color32,
) {
    let hue_color = Color32::from(egui::ecolor::Hsva::new(hue, 1.0, 1.0, 1.0));
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), Color32::WHITE);
    mesh.colored_vertex(rect.right_top(), hue_color);
    mesh.colored_vertex(rect.left_bottom(), Color32::BLACK);
    mesh.colored_vertex(rect.right_bottom(), Color32::BLACK);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    ui.painter().add(egui::Shape::mesh(mesh));

    let marker = egui::pos2(
        rect.left() + saturation * rect.width(),
        rect.bottom() - value * rect.height(),
    );
    ui.painter().circle_filled(marker, 5.0, selected_color);
}

fn paint_hue_picker(ui: &egui::Ui, rect: egui::Rect, hue: f32, selected_color: Color32) {
    let segments = 12_u32;
    let mut mesh = egui::Mesh::default();
    for index in 0..=segments {
        let x = rect.left() + rect.width() * index as f32 / segments as f32;
        let color = Color32::from(egui::ecolor::Hsva::new(
            index as f32 / segments as f32,
            1.0,
            1.0,
            1.0,
        ));
        let top = mesh.vertices.len() as u32;
        mesh.colored_vertex(egui::pos2(x, rect.top()), color);
        mesh.colored_vertex(egui::pos2(x, rect.bottom()), color);
        if index > 0 {
            let previous_top = top - 2;
            let previous_bottom = top - 1;
            let current_bottom = top + 1;
            mesh.add_triangle(previous_top, top, current_bottom);
            mesh.add_triangle(previous_top, current_bottom, previous_bottom);
        }
    }
    ui.painter().add(egui::Shape::mesh(mesh));

    let marker_x = rect.left() + hue * rect.width();
    ui.painter().circle_filled(
        egui::pos2(marker_x, rect.center().y),
        rect.height() * 0.5,
        selected_color,
    );
}

fn selectable_chip(
    ui: &mut egui::Ui,
    selected: &mut BackgroundMode,
    value: BackgroundMode,
    text: &str,
) {
    let is_selected = *selected == value;
    let button = egui::Button::new(RichText::new(text).size(11.0).color(INPUT_TEXT).strong())
        .fill(if is_selected {
            Color32::from_rgb(225, 221, 255)
        } else {
            Color32::WHITE
        })
        .rounding(7.0);
    if ui.add(button).clicked() {
        *selected = value;
    }
}

fn extract_preview_frame(input: &Path) -> Result<PreviewFrame, String> {
    let duration = probe_duration(input)?;
    if !duration.is_finite() || duration < 0.0 {
        return Err("FFprobe вернул некорректную длительность видео".to_owned());
    }
    let mut timestamp = format!("{:.3}", duration / 2.0);
    let (source_width, source_height) = probe_video_dimensions(input)?;

    let scale = (480.0 / source_width as f32)
        .min(480.0 / source_height as f32)
        .min(1.0);
    let width = ((source_width as f32 * scale).round() as usize).max(1);
    let height = ((source_height as f32 * scale).round() as usize).max(1);
    let filter = format!("scale={width}:{height},setsar=1,format=rgba");
    let mut rgba = decode_preview_rgba(input, &timestamp, &filter, None, width, height)?;
    if rgba.is_empty() && timestamp != "0.000" {
        timestamp = "0.000".to_owned();
        rgba = decode_preview_rgba(input, &timestamp, &filter, None, width, height)?;
    }
    if rgba.is_empty() {
        return Err("FFmpeg не смог извлечь кадр для превью".to_owned());
    }
    let blurred_screen = if source_width > source_height {
        let main_height =
            ((PREVIEW_FRAME_WIDTH as f64 * source_height as f64 / source_width as f64).round()
                as usize)
                .clamp(1, PREVIEW_FRAME_HEIGHT - 1);
        let top_height = (PREVIEW_FRAME_HEIGHT - main_height) / 2;
        let bottom_height = PREVIEW_FRAME_HEIGHT - main_height - top_height;
        let filter = format!(
            "[0:v]split=3[main_src][top_src][bottom_src];\
             [main_src]scale={PREVIEW_FRAME_WIDTH}:{main_height}[main];\
             [top_src]scale={PREVIEW_FRAME_WIDTH}:{top_height}:force_original_aspect_ratio=increase,\
             crop={PREVIEW_FRAME_WIDTH}:{top_height},vflip,boxblur=10:2[top];\
             [bottom_src]scale={PREVIEW_FRAME_WIDTH}:{bottom_height}:force_original_aspect_ratio=increase,\
             crop={PREVIEW_FRAME_WIDTH}:{bottom_height},vflip,boxblur=10:2[bottom];\
             [top][main][bottom]vstack=inputs=3,setsar=1,format=rgba[out]"
        );
        let frame = decode_preview_rgba(
            input,
            &timestamp,
            &filter,
            Some("[out]"),
            PREVIEW_FRAME_WIDTH,
            PREVIEW_FRAME_HEIGHT,
        )?;
        if frame.is_empty() {
            return Err("FFmpeg не смог собрать размытый кадр превью".to_owned());
        }
        Some(frame)
    } else {
        None
    };

    Ok(PreviewFrame {
        width,
        height,
        rgba,
        blurred_screen,
    })
}

fn extract_banner_preview_frame(input: &Path) -> Result<BannerPreviewFrame, String> {
    let (source_width, source_height) = probe_video_dimensions(input)?;
    let extension = input
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let timestamp = if matches!(extension.as_str(), "png" | "jpg" | "jpeg") {
        "0.000".to_owned()
    } else {
        let duration = probe_duration(input)?;
        if !duration.is_finite() || duration < 0.0 {
            return Err("FFprobe вернул некорректную длительность баннера".to_owned());
        }
        format!("{:.3}", duration / 2.0)
    };

    let scale = (480.0 / source_width as f32)
        .min(480.0 / source_height as f32)
        .min(1.0);
    let width = ((source_width as f32 * scale).round() as usize).max(1);
    let height = ((source_height as f32 * scale).round() as usize).max(1);
    let filter = format!("scale={width}:{height},setsar=1,format=rgba");
    let mut rgba = decode_preview_rgba(input, &timestamp, &filter, None, width, height)?;
    if rgba.is_empty() && timestamp != "0.000" {
        rgba = decode_preview_rgba(input, "0.000", &filter, None, width, height)?;
    }
    if rgba.is_empty() {
        return Err("FFmpeg не смог извлечь кадр баннера".to_owned());
    }

    Ok(BannerPreviewFrame {
        width,
        height,
        source_width,
        source_height,
        rgba,
    })
}

fn paint_clipped_texture(
    ui: &egui::Ui,
    texture: &egui::TextureHandle,
    image_rect: egui::Rect,
    uv: egui::Rect,
    clip_rect: egui::Rect,
    rounding: f32,
) {
    let visible_rect = image_rect.intersect(clip_rect);
    if visible_rect.width() <= 0.0 || visible_rect.height() <= 0.0 {
        return;
    }
    let uv_min = egui::pos2(
        uv.left() + uv.width() * (visible_rect.left() - image_rect.left()) / image_rect.width(),
        uv.top() + uv.height() * (visible_rect.top() - image_rect.top()) / image_rect.height(),
    );
    let uv_max = egui::pos2(
        uv.left() + uv.width() * (visible_rect.right() - image_rect.left()) / image_rect.width(),
        uv.top() + uv.height() * (visible_rect.bottom() - image_rect.top()) / image_rect.height(),
    );
    egui::Image::new(texture)
        .uv(egui::Rect::from_min_max(uv_min, uv_max))
        .fit_to_exact_size(visible_rect.size())
        .rounding(rounding)
        .paint_at(ui, visible_rect);
}

fn paint_phone_frame_overlay(
    ui: &egui::Ui,
    outer: egui::Rect,
    inner: egui::Rect,
    outer_rounding: f32,
    inner_rounding: f32,
    color: Color32,
) {
    let segments_per_corner = 8;
    let outer_points = rounded_rect_contour(outer, outer_rounding, segments_per_corner);
    let inner_points = rounded_rect_contour(inner, inner_rounding, segments_per_corner);
    let point_count = outer_points.len();
    let mut mesh = egui::Mesh::default();
    for point in outer_points.into_iter().chain(inner_points.iter().copied()) {
        mesh.colored_vertex(point, color);
    }

    let inner_offset = point_count as u32;
    for index in 0..point_count {
        let current = index as u32;
        let next = ((index + 1) % point_count) as u32;
        mesh.add_triangle(current, next, inner_offset + next);
        mesh.add_triangle(current, inner_offset + next, inner_offset + current);
    }
    ui.painter().add(egui::Shape::mesh(mesh));
}

fn rounded_rect_contour(rect: egui::Rect, rounding: f32, segments: usize) -> Vec<egui::Pos2> {
    let radius = rounding.min(rect.width().min(rect.height()) * 0.5);
    let corners = [
        (
            egui::pos2(rect.left() + radius, rect.top() + radius),
            std::f32::consts::PI,
            std::f32::consts::PI * 1.5,
        ),
        (
            egui::pos2(rect.right() - radius, rect.top() + radius),
            std::f32::consts::PI * 1.5,
            std::f32::consts::TAU,
        ),
        (
            egui::pos2(rect.right() - radius, rect.bottom() - radius),
            0.0,
            std::f32::consts::FRAC_PI_2,
        ),
        (
            egui::pos2(rect.left() + radius, rect.bottom() - radius),
            std::f32::consts::FRAC_PI_2,
            std::f32::consts::PI,
        ),
    ];
    let mut points = Vec::with_capacity(4 * (segments + 1));
    for (center, start, end) in corners {
        for step in 0..=segments {
            let angle = start + (end - start) * step as f32 / segments as f32;
            points.push(egui::pos2(
                center.x + radius * angle.cos(),
                center.y + radius * angle.sin(),
            ));
        }
    }
    points
}

fn wrap_preview_text(text: &str, line_limit: usize, total_limit: usize) -> Vec<String> {
    if line_limit == 0 || total_limit == 0 {
        return Vec::new();
    }

    let limited_text: String = text.chars().take(total_limit).collect();
    let mut lines = Vec::new();
    let mut current_line = String::new();

    for word in limited_text.split_whitespace() {
        let word_chars: Vec<char> = word.chars().collect();
        if word_chars.len() > line_limit {
            if !current_line.is_empty() {
                lines.push(std::mem::take(&mut current_line));
            }
            lines.extend(
                word_chars
                    .chunks(line_limit)
                    .map(|chunk| chunk.iter().collect()),
            );
        } else if current_line.is_empty() {
            current_line.push_str(word);
        } else if current_line.chars().count() + 1 + word_chars.len() <= line_limit {
            current_line.push(' ');
            current_line.push_str(word);
        } else {
            lines.push(std::mem::take(&mut current_line));
            current_line.push_str(word);
        }
    }

    if !current_line.is_empty() {
        lines.push(current_line);
    }
    lines
}

fn paint_preview_text(
    painter: &egui::Painter,
    position: egui::Pos2,
    text: &str,
    font: egui::FontId,
    color: Color32,
    outline_color: Option<Color32>,
    scale: f32,
) {
    if let Some(outline_color) = outline_color {
        let outline_width = scale;
        for offset in [
            egui::vec2(-outline_width, 0.0),
            egui::vec2(outline_width, 0.0),
            egui::vec2(0.0, -outline_width),
            egui::vec2(0.0, outline_width),
            egui::vec2(-outline_width, -outline_width),
            egui::vec2(outline_width, -outline_width),
            egui::vec2(-outline_width, outline_width),
            egui::vec2(outline_width, outline_width),
        ] {
            painter.text(
                position + offset,
                egui::Align2::CENTER_CENTER,
                text,
                font.clone(),
                outline_color,
            );
        }
    }
    painter.text(position, egui::Align2::CENTER_CENTER, text, font, color);
}

fn paint_spaced_text(
    painter: &egui::Painter,
    center: egui::Pos2,
    text: &str,
    font: egui::FontId,
    color: Color32,
) {
    let glyphs: Vec<String> = text.chars().map(|character| character.to_string()).collect();
    let glyph_widths: Vec<f32> = glyphs
        .iter()
        .map(|glyph| {
            painter
                .layout_no_wrap(glyph.clone(), font.clone(), color)
                .size()
                .x
        })
        .collect();
    let letter_spacing = 2.5;
    let total_width = glyph_widths.iter().sum::<f32>()
        + letter_spacing * glyphs.len().saturating_sub(1) as f32;
    let mut x = center.x - total_width * 0.5;

    for (glyph, width) in glyphs.iter().zip(glyph_widths) {
        let position = egui::pos2(x + width * 0.5, center.y);
        painter.text(
            position,
            egui::Align2::CENTER_CENTER,
            glyph,
            font.clone(),
            color,
        );
        x += width + letter_spacing;
    }
}

fn probe_video_dimensions(input: &Path) -> Result<(usize, usize), String> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height:stream_tags=rotate:stream_side_data=rotation",
            "-of",
            "default=noprint_wrappers=1",
        ])
        .arg(input)
        .output()
        .map_err(|error| format!("не удалось запустить FFprobe: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }

    let output = String::from_utf8_lossy(&output.stdout);
    let mut width = None;
    let mut height = None;
    let mut rotation = None;
    for line in output.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key {
            "width" => width = value.trim().parse::<usize>().ok(),
            "height" => height = value.trim().parse::<usize>().ok(),
            "rotation" | "TAG:rotate" => {
                rotation = Some(value.trim().parse::<f64>().map_err(|error| {
                    format!("FFprobe вернул некорректный угол поворота: {error}")
                })?);
            }
            _ => {}
        }
    }

    let mut width =
        width.ok_or_else(|| "FFprobe не смог определить ширину видеокадра".to_owned())?;
    let mut height =
        height.ok_or_else(|| "FFprobe не смог определить высоту видеокадра".to_owned())?;
    if width == 0 || height == 0 {
        return Err("FFprobe вернул нулевой размер видеокадра".to_owned());
    }
    if rotation.unwrap_or(0.0).abs().round() as i32 % 180 == 90 {
        std::mem::swap(&mut width, &mut height);
    }
    Ok((width, height))
}

fn decode_preview_rgba(
    input: &Path,
    timestamp: &str,
    filter: &str,
    output_label: Option<&str>,
    width: usize,
    height: usize,
) -> Result<Vec<u8>, String> {
    let expected_len = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "слишком большой размер кадра превью".to_owned())?;
    let mut command = Command::new("ffmpeg");
    command
        .args(["-v", "error", "-ss", timestamp, "-i"])
        .arg(input);
    if let Some(output_label) = output_label {
        command.args(["-filter_complex", filter, "-map", output_label]);
    } else {
        command.args(["-map", "0:v:0", "-vf", filter]);
    }
    let output = command
        .args([
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "pipe:1",
        ])
        .output()
        .map_err(|error| format!("не удалось запустить FFmpeg: {error}"))?;
    if output.stdout.len() == expected_len {
        return Ok(output.stdout);
    }
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    if output.stdout.is_empty() {
        return Ok(Vec::new());
    }

    if output.stdout.len() != expected_len {
        return Err(format!(
            "FFmpeg вернул кадр неожиданного размера ({} байт вместо {expected_len})",
            output.stdout.len()
        ));
    }
    Ok(output.stdout)
}

fn tool_exists(name: &str) -> bool {
    Command::new(name)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn process_video(config: JobConfig, tx: &Sender<WorkerMessage>) -> Result<PathBuf, String> {
    let stem = config
        .input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("video");
    let export_dir = config.output.join(stem);
    fs::create_dir_all(&export_dir)
        .map_err(|e| format!("Не удалось создать папку экспорта: {e}"))?;

    let duration = probe_duration(&config.input)?;
    let count = config.parts.clamp(1, 100);
    let split = count > 1;
    let segment_duration = duration / count as f64;
    let workspace = std::env::temp_dir().join(format!(
        "frame-studio-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    ));
    fs::create_dir_all(&workspace)
        .map_err(|e| format!("Не удалось создать временную папку: {e}"))?;
    let font_path = workspace.join("Rubik.ttf");

    log(tx, format!("Исходное видео: {} сек.", duration.round()));
    log(
        tx,
        format!(
            "Подготовка {} {}",
            count,
            if split { "частей" } else { "видео" }
        ),
    );

    let result = (|| {
        fs::write(&font_path, include_bytes!("../Rubik.ttf"))
            .map_err(|e| format!("Не удалось подготовить шрифт Rubik: {e}"))?;
        for index in 0..count {
            let raw = workspace.join(format!("input_{index}.mp4"));
            let start = if split {
                index as f64 * segment_duration
            } else {
                0.0
            };
            let part_duration = if index + 1 == count {
                duration - start
            } else {
                segment_duration
            };
            if split {
                run_command(
                    Command::new("ffmpeg")
                        .args(["-y", "-ss"])
                        .arg(format!("{start:.3}"))
                        .arg("-i")
                        .arg(&config.input)
                        .arg("-t")
                        .arg(format!("{part_duration:.3}"))
                        .args(["-c", "copy", "-avoid_negative_ts", "make_zero"])
                        .arg(&raw),
                    "Нарезка исходного видео",
                )?;
            } else {
                fs::copy(&config.input, &raw)
                    .map_err(|e| format!("Не удалось подготовить исходный файл: {e}"))?;
            }

            let vertical = workspace.join(format!("vertical_{index}.mp4"));
            convert_vertical(&raw, &vertical, config.background)?;
            log(
                tx,
                format!(
                    "Фрагмент {}/{}: вертикальный формат готов",
                    index + 1,
                    count
                ),
            );
            tx.send(WorkerMessage::Progress(index as f32 / count as f32 * 0.72))
                .ok();

            let mut current = vertical;
            if !config.header.is_empty() || !config.footer.is_empty() {
                let with_text = workspace.join(format!("text_{index}.mp4"));
                add_text(
                    &current,
                    &with_text,
                    &config.header,
                    &config.footer,
                    &font_path,
                    TextStyle {
                        color: config.text_color,
                        outline_color: config.text_outline_color,
                        outline: config.text_outline,
                    },
                )?;
                current = with_text;
            }

            let subtitle_file = if let Some((exe, model)) = &config.whisper {
                log(tx, "Распознавание речи через whisper.cpp…".into());
                Some(transcribe(exe, model, &current, &workspace, index)?)
            } else if let Some(subtitle) = &config.subtitles {
                let extension = subtitle
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .unwrap_or("srt")
                    .to_ascii_lowercase();
                let shifted = workspace.join(format!("subtitles_{index}.{extension}"));
                shift_subtitle_file(subtitle, &shifted, start, part_duration)?;
                Some(shifted)
            } else {
                None
            };
            if let Some(subtitle) = subtitle_file {
                let with_subs = workspace.join(format!("subtitles_{index}.mp4"));
                add_subtitles(&current, &subtitle, &with_subs, &config, &font_path)?;
                current = with_subs;
            }

            if (config.speed - 1.0).abs() > 0.01 {
                let sped = workspace.join(format!("speed_{index}.mp4"));
                speed_up(&current, &sped, config.speed, has_audio(&current)?)?;
                current = sped;
            }

            let file_name = if split {
                format!("{stem}_part_{}.mp4", index + 1)
            } else {
                format!("{stem}_edited.mp4")
            };
            let final_path = export_dir.join(file_name);
            if let Some(banner) = &config.banner {
                if banner.is_file() {
                    add_banner(&current, banner, &final_path)?;
                } else {
                    log(
                        tx,
                        format!("Баннер не найден, пропускаю: {}", banner.display()),
                    );
                    fs::copy(&current, &final_path)
                        .map_err(|e| format!("Не удалось записать результат: {e}"))?;
                }
            } else {
                fs::copy(&current, &final_path)
                    .map_err(|e| format!("Не удалось записать результат: {e}"))?;
            }
            tx.send(WorkerMessage::Progress((index + 1) as f32 / count as f32))
                .ok();
            log(tx, format!("Сохранено: {}", final_path.display()));
        }
        Ok(export_dir.clone())
    })();

    let _ = fs::remove_dir_all(&workspace);
    result
}

fn probe_duration(input: &Path) -> Result<f64, String> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(input)
        .output()
        .map_err(|e| format!("Не удалось запустить FFprobe: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<f64>()
        .map_err(|e| format!("FFprobe вернул некорректную длительность: {e}"))
}

fn has_audio(input: &Path) -> Result<bool, String> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=index",
            "-of",
            "csv=p=0",
        ])
        .arg(input)
        .output()
        .map_err(|e| format!("Не удалось проверить аудиодорожку: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    Ok(!String::from_utf8_lossy(&output.stdout).trim().is_empty())
}

fn convert_vertical(input: &Path, output: &Path, background: BackgroundMode) -> Result<(), String> {
    let (source_width, source_height) = probe_video_dimensions(input)?;
    let filter = if source_width < source_height {
        "[0:v]scale=1080:1920:force_original_aspect_ratio=increase,crop=1080:1920,setsar=1[v]"
            .to_owned()
    } else {
        let foreground_height =
            ((1080.0 * source_height as f64 / source_width as f64).round() as usize).clamp(2, 1920)
                / 2
                * 2;
        match background {
            BackgroundMode::Blur => {
                let top_height = (1920 - foreground_height) / 2;
                let bottom_height = 1920 - foreground_height - top_height;
                format!(
                    "[0:v]split=3[main_src][top_src][bottom_src];\
                     [main_src]scale=1080:{foreground_height}[main];\
                     [top_src]scale=1080:{top_height}:force_original_aspect_ratio=increase,\
                     crop=1080:{top_height},vflip,boxblur=20:5[top];\
                     [bottom_src]scale=1080:{bottom_height}:force_original_aspect_ratio=increase,\
                     crop=1080:{bottom_height},vflip,boxblur=20:5[bottom];\
                     [top][main][bottom]vstack=inputs=3,setsar=1[v]"
                )
            }
            BackgroundMode::Black => format!(
                "color=c=black:s=1080x1920:r=30[bg];\
                 [0:v]scale=1080:{foreground_height}:force_original_aspect_ratio=decrease[fg];\
                 [bg][fg]overlay=(W-w)/2:(H-h)/2:shortest=1,setsar=1[v]"
            ),
        }
    };
    run_command(
        Command::new("ffmpeg")
            .args(["-y", "-i"])
            .arg(input)
            .args(["-filter_complex", &filter, "-map", "[v]", "-map", "0:a?"])
            .args([
                "-c:v", "libx264", "-preset", "fast", "-crf", "23", "-pix_fmt", "yuv420p",
            ])
            .args(["-c:a", "aac", "-movflags", "+faststart"])
            .arg(output),
        "Конвертация в 9:16",
    )
}

fn add_text(
    input: &Path,
    output: &Path,
    header: &str,
    footer: &str,
    font_path: &Path,
    style: TextStyle,
) -> Result<(), String> {
    let font_path = escape_filter_path(font_path);
    let color = color_to_ffmpeg(style.color);
    let border_color = color_to_ffmpeg(style.outline_color);
    let border_width = if style.outline { "3" } else { "0" };
    let mut filters = Vec::new();
    if !header.is_empty() {
        filters.push(format!(
            "drawtext=fontfile='{font_path}':text='{}':fontcolor={color}:fontsize=72:x=(w-text_w)/2:y=h*0.06:borderw={border_width}:bordercolor={border_color}",
            escape_drawtext(header),
        ));
    }
    if !footer.is_empty() {
        filters.push(format!(
            "drawtext=fontfile='{font_path}':text='{}':fontcolor={color}:fontsize=56:x=(w-text_w)/2:y=h*0.84:borderw={border_width}:bordercolor={border_color}",
            escape_drawtext(footer),
        ));
    }
    run_command(
        Command::new("ffmpeg")
            .args(["-y", "-i"])
            .arg(input)
            .args(["-vf", &filters.join(",")])
            .args([
                "-c:v",
                "libx264",
                "-preset",
                "fast",
                "-crf",
                "23",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-movflags",
                "+faststart",
            ])
            .arg(output),
        "Добавление текста",
    )
}

fn add_subtitles(
    input: &Path,
    subtitle: &Path,
    output: &Path,
    config: &JobConfig,
    font_path: &Path,
) -> Result<(), String> {
    let file = escape_filter_path(subtitle);
    let fonts_dir = font_path
        .parent()
        .ok_or_else(|| "Не удалось определить папку шрифта Rubik".to_owned())?;
    let fonts_dir = escape_filter_path(fonts_dir);
    let outline = if config.subtitle_outline { "3" } else { "0" };
    let primary_color = color_to_ass(config.subtitle_color);
    let outline_color = color_to_ass(config.subtitle_outline_color);
    let filter = format!(
        "subtitles='{file}':fontsdir='{fonts_dir}':force_style='FontName=Rubik,FontSize=40,PrimaryColour={primary_color},OutlineColour={outline_color},Outline={outline},Alignment=2,MarginV=550'"
    );
    run_command(
        Command::new("ffmpeg")
            .args(["-y", "-i"])
            .arg(input)
            .args([
                "-vf",
                &filter,
                "-c:v",
                "libx264",
                "-preset",
                "fast",
                "-crf",
                "23",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-movflags",
                "+faststart",
            ])
            .arg(output),
        "Добавление субтитров",
    )
}

fn color_to_ffmpeg(color: Color32) -> String {
    let [red, green, blue, alpha] = color.to_srgba_unmultiplied();
    format!(
        "0x{red:02X}{green:02X}{blue:02X}@{:.3}",
        alpha as f32 / 255.0
    )
}

fn color_to_ass(color: Color32) -> String {
    let [red, green, blue, alpha] = color.to_srgba_unmultiplied();
    format!("&H{:02X}{blue:02X}{green:02X}{red:02X}", 255 - alpha)
}

fn speed_up(input: &Path, output: &Path, speed: f32, audio: bool) -> Result<(), String> {
    let mut command = Command::new("ffmpeg");
    command.args(["-y", "-i"]).arg(input);
    if audio {
        let filter = format!("[0:v]setpts=PTS/{speed}[v];[0:a]atempo={speed}[a]");
        command.args(["-filter_complex", &filter, "-map", "[v]", "-map", "[a]"]);
    } else {
        let filter = format!("setpts=PTS/{speed}");
        command.args(["-vf", &filter, "-an"]);
    }
    command
        .args([
            "-c:v", "libx264", "-preset", "fast", "-crf", "23", "-pix_fmt", "yuv420p",
        ])
        .args(["-c:a", "aac", "-movflags", "+faststart"])
        .arg(output);
    run_command(&mut command, "Изменение скорости")
}

fn add_banner(input: &Path, banner: &Path, output: &Path) -> Result<(), String> {
    run_command(
        Command::new("ffmpeg")
            .args(["-y", "-i"])
            .arg(input)
            .args(["-stream_loop", "-1", "-i"])
            .arg(banner)
            .args([
                "-filter_complex",
                "[0:v][1:v]overlay=(main_w-overlay_w)/2:main_h-overlay_h:shortest=1[v]",
                "-map",
                "[v]",
                "-map",
                "0:a?",
                "-shortest",
                "-c:v",
                "libx264",
                "-preset",
                "fast",
                "-crf",
                "23",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-movflags",
                "+faststart",
            ])
            .arg(output),
        "Добавление баннера",
    )
}

fn transcribe(
    exe: &Path,
    model: &Path,
    input: &Path,
    workspace: &Path,
    index: usize,
) -> Result<PathBuf, String> {
    let prefix = workspace.join(format!("transcript_{index}"));
    run_command(
        Command::new(exe)
            .args(["-m"])
            .arg(model)
            .args(["-f"])
            .arg(input)
            .args(["-osrt", "-of"])
            .arg(&prefix),
        "Распознавание речи whisper.cpp",
    )?;
    let subtitle = prefix.with_extension("srt");
    if !subtitle.is_file() {
        return Err(format!(
            "whisper.cpp не создал файл субтитров: {}",
            subtitle.display()
        ));
    }
    Ok(subtitle)
}

fn shift_subtitle_file(
    source: &Path,
    destination: &Path,
    offset: f64,
    duration: f64,
) -> Result<(), String> {
    let content = fs::read_to_string(source)
        .map_err(|e| format!("Не удалось прочитать субтитры {}: {e}", source.display()))?;
    let extension = source
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("srt")
        .to_ascii_lowercase();
    let shifted = match extension.as_str() {
        "srt" => shift_srt(&content, offset, duration),
        "ass" | "ssa" => shift_ass(&content, offset, duration),
        _ => return Err(format!("Неподдерживаемый формат субтитров: {extension}")),
    };
    fs::write(destination, shifted).map_err(|e| format!("Не удалось подготовить субтитры: {e}"))
}

fn shift_srt(content: &str, offset: f64, duration: f64) -> String {
    let normalized = content.replace("\r\n", "\n");
    let mut output = Vec::new();
    for block in normalized
        .split("\n\n")
        .filter(|block| !block.trim().is_empty())
    {
        let mut lines: Vec<String> = block.lines().map(str::to_owned).collect();
        let Some(index) = lines.iter().position(|line| line.contains("-->")) else {
            output.push(lines.join("\n"));
            continue;
        };
        let Some((start, end)) = parse_srt_range(&lines[index]) else {
            output.push(lines.join("\n"));
            continue;
        };
        let part_end = offset + duration;
        if end <= offset || start >= part_end {
            continue;
        }
        let clipped_start = (start - offset).max(0.0);
        let clipped_end = (end - offset).min(duration);
        lines[index] = format!(
            "{} --> {}",
            format_srt_time(clipped_start),
            format_srt_time(clipped_end)
        );
        output.push(lines.join("\n"));
    }
    if output.is_empty() {
        String::new()
    } else {
        format!("{}\n", output.join("\n\n"))
    }
}

fn shift_ass(content: &str, offset: f64, duration: f64) -> String {
    let mut output = Vec::new();
    let part_end = offset + duration;
    for line in content.lines() {
        let Some(rest) = line.strip_prefix("Dialogue:") else {
            output.push(line.to_owned());
            continue;
        };
        let mut fields = rest.splitn(3, ',');
        let layer = fields.next().unwrap_or_default();
        let Some(start_text) = fields.next() else {
            output.push(line.to_owned());
            continue;
        };
        let Some(tail) = fields.next() else {
            output.push(line.to_owned());
            continue;
        };
        let mut tail_fields = tail.splitn(2, ',');
        let end_text = tail_fields.next().unwrap_or_default();
        let remaining = tail_fields.next().unwrap_or_default();
        let (Some(start), Some(end)) = (parse_ass_time(start_text), parse_ass_time(end_text))
        else {
            output.push(line.to_owned());
            continue;
        };
        if end <= offset || start >= part_end {
            continue;
        }
        output.push(format!(
            "Dialogue:{layer},{},{},{}",
            format_ass_time((start - offset).max(0.0)),
            format_ass_time((end - offset).min(duration)),
            remaining
        ));
    }
    format!("{}\n", output.join("\n"))
}

fn parse_srt_range(line: &str) -> Option<(f64, f64)> {
    let (start, end) = line.split_once("-->")?;
    Some((
        parse_srt_time(start.trim())?,
        parse_srt_time(end.split_whitespace().next()?)?,
    ))
}

fn parse_srt_time(value: &str) -> Option<f64> {
    let (hms, millis) = value.split_once(',')?;
    let mut parts = hms.split(':');
    let hours = parts.next()?.parse::<f64>().ok()?;
    let minutes = parts.next()?.parse::<f64>().ok()?;
    let seconds = parts.next()?.parse::<f64>().ok()?;
    Some(hours * 3600.0 + minutes * 60.0 + seconds + millis.parse::<f64>().ok()? / 1000.0)
}

fn parse_ass_time(value: &str) -> Option<f64> {
    let (hms, centis) = value.split_once('.')?;
    let mut parts = hms.split(':');
    let hours = parts.next()?.parse::<f64>().ok()?;
    let minutes = parts.next()?.parse::<f64>().ok()?;
    let seconds = parts.next()?.parse::<f64>().ok()?;
    Some(hours * 3600.0 + minutes * 60.0 + seconds + centis.parse::<f64>().ok()? / 100.0)
}

fn format_srt_time(value: f64) -> String {
    let millis = (value.max(0.0) * 1000.0).round() as u64;
    let hours = millis / 3_600_000;
    let minutes = (millis / 60_000) % 60;
    let seconds = (millis / 1000) % 60;
    let remainder = millis % 1000;
    format!("{hours:02}:{minutes:02}:{seconds:02},{remainder:03}")
}

fn format_ass_time(value: f64) -> String {
    let centis = (value.max(0.0) * 100.0).round() as u64;
    let hours = centis / 360_000;
    let minutes = (centis / 6000) % 60;
    let seconds = (centis / 100) % 60;
    let remainder = centis % 100;
    format!("{hours}:{minutes:02}:{seconds:02}.{remainder:02}")
}

fn run_command(command: &mut Command, label: &str) -> Result<(), String> {
    let output = command
        .output()
        .map_err(|e| format!("{label}: не удалось запустить команду: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!("{label}: {}", tail(&stderr, 1800)))
    }
}

fn tail(text: &str, limit: usize) -> String {
    let start = text
        .char_indices()
        .rev()
        .nth(limit)
        .map(|(i, _)| i)
        .unwrap_or(0);
    text[start..].trim().to_owned()
}

fn lowercase_first_character(text: &str) -> String {
    let mut chars = text.chars();
    let mut result = String::new();
    if let Some(first) = chars.next() {
        result.extend(first.to_lowercase());
    }
    result.extend(chars);
    result
}

fn escape_drawtext(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace(':', "\\:")
        .replace('\'', "\\'")
        .replace('%', "\\%")
        .replace(',', "\\,")
        .replace('[', "\\[")
        .replace(']', "\\]")
        .replace('\n', " ")
}

fn escape_filter_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .replace(':', "\\:")
        .replace('\'', "\\'")
}

fn log(tx: &Sender<WorkerMessage>, line: String) {
    let _ = tx.send(WorkerMessage::Log(line));
}

fn main() -> eframe::Result<()> {
    let icon = load_icon();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Video Studio")
            .with_fullscreen(false)
            .with_decorations(true)
            .with_inner_size([1433.0, 958.0])
            .with_resizable(false)
            .with_close_button(true)
            .with_minimize_button(true)
            .with_maximize_button(false)
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        "Video Studio",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}

#[cfg(test)]
mod tests {
    use super::{
        color_to_ass, color_to_ffmpeg, compact_log_message, lowercase_first_character, shift_ass,
        shift_srt, wrap_preview_text,
    };
    use eframe::egui::Color32;

    #[test]
    fn compacts_log_messages_to_one_bounded_line() {
        assert_eq!(
            compact_log_message("Не удалось создать превью:\nподробности ошибки"),
            "Не удалось создать превью: подробности ошибки"
        );
        let long_message = "а".repeat(181);
        let compact = compact_log_message(&long_message);
        assert_eq!(compact.chars().count(), 181);
        assert!(compact.ends_with('…'));
        assert!(!compact.contains('\n'));
    }

    #[test]
    fn lowercases_only_the_first_status_character() {
        assert_eq!(
            lowercase_first_character("Студия готова к работе."),
            "студия готова к работе."
        );
        assert_eq!(lowercase_first_character(""), "");
    }

    #[test]
    fn wraps_preview_text_and_applies_character_limit() {
        assert_eq!(
            wrap_preview_text("hello world again", 15, 60),
            ["hello world", "again"]
        );
        assert_eq!(
            wrap_preview_text("abcdefghijklmnop", 15, 30),
            ["abcdefghijklmno", "p"]
        );
        assert_eq!(
            wrap_preview_text("123456789012345678901234567890extra", 15, 30),
            ["123456789012345", "678901234567890"]
        );
    }

    #[test]
    fn converts_custom_colors_to_ffmpeg_and_ass_formats() {
        let color = Color32::from_rgb(0x12, 0x34, 0x56);
        assert_eq!(color_to_ffmpeg(color), "0x123456@1.000");
        assert_eq!(color_to_ass(color), "&H00563412");
        let translucent = Color32::from_rgba_unmultiplied(0x10, 0x30, 0x50, 128);
        assert_eq!(color_to_ffmpeg(translucent), "0x113151@0.502");
        assert_eq!(color_to_ass(translucent), "&H7F513111");
    }

    #[test]
    fn shifts_and_clips_srt_cues_to_each_part() {
        let input = "1\n00:00:09,000 --> 00:00:11,500\nПривет\n\n2\n00:00:14,000 --> 00:00:16,000\nМир\n\n3\n00:00:20,000 --> 00:00:21,000\nПозже";
        let output = shift_srt(input, 10.0, 5.0);
        assert!(output.contains("00:00:00,000 --> 00:00:01,500"));
        assert!(output.contains("00:00:04,000 --> 00:00:05,000"));
        assert!(!output.contains("Позже"));
    }

    #[test]
    fn shifts_and_clips_ass_dialogue_lines() {
        let input = "[Events]\nDialogue: 0,0:00:09.00,0:00:11.50,Default,,0,0,0,,Привет\nDialogue: 0,0:00:20.00,0:00:21.00,Default,,0,0,0,,Позже";
        let output = shift_ass(input, 10.0, 5.0);
        assert!(output.contains("Dialogue: 0,0:00:00.00,0:00:01.50,Default"));
        assert!(!output.contains("Позже"));
    }
}
