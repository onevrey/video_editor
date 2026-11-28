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
const GREEN: Color32 = Color32::from_rgb(72, 205, 153);
const INPUT_TEXT: Color32 = Color32::from_rgb(24, 27, 33);
const INPUT_HINT: Color32 = Color32::from_rgb(95, 101, 112);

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
    logs: Vec<String>,
    receiver: Option<Receiver<WorkerMessage>>,
    sender: Sender<WorkerMessage>,
}

enum WorkerMessage {
    Log(String),
    Progress(f32),
    Finished(Result<PathBuf, String>),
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
        let home = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .unwrap_or_else(|_| ".".into());
        let media_tools_available = tool_exists("ffmpeg") && tool_exists("ffprobe");
        Self {
            video_path: String::new(),
            banner_path: String::new(),
            output_folder: home,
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
            logs: vec![if media_tools_available {
                "Студия готова к работе. Добавьте исходное видео.".into()
            } else {
                "Установите FFmpeg и добавьте ffmpeg/ffprobe в PATH.".into()
            }],
            logo,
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
                "video" => self.video_path = path.to_string_lossy().into_owned(),
                "banner" => self.banner_path = path.to_string_lossy().into_owned(),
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

    fn start(&mut self) {
        let input = PathBuf::from(self.video_path.trim());
        let output_dir = PathBuf::from(self.output_folder.trim());
        if !input.is_file() {
            self.logs.push("Выберите существующий видеофайл".into());
            return;
        }
        if !tool_exists("ffmpeg") || !tool_exists("ffprobe") {
            self.logs.push("Не найдены FFmpeg/FFprobe в PATH".into());
            return;
        }
        if !output_dir.is_dir() {
            self.logs
                .push("Выберите существующую папку сохранения".into());
            return;
        }
        if self.use_subtitles
            && self.auto_subtitles
            && (!Path::new(&self.whisper_exe).is_file()
                || !Path::new(&self.whisper_model).is_file())
        {
            self.logs.push("Укажите whisper-cli и файл модели".into());
            return;
        }
        if self.use_subtitles && !self.auto_subtitles && !Path::new(&self.subtitle_path).is_file() {
            self.logs.push("Выберите файл субтитров SRT/ASS".into());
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
        self.logs.push("Начинаю обработку видео.".into());
        let tx = self.sender.clone();
        thread::spawn(move || {
            let result = process_video(config, &tx);
            let _ = tx.send(WorkerMessage::Finished(result));
        });
    }

    fn poll_worker(&mut self) {
        let mut messages = Vec::new();
        if let Some(rx) = &self.receiver {
            while let Ok(message) = rx.try_recv() {
                messages.push(message);
            }
        }
        for message in messages {
            match message {
                WorkerMessage::Log(line) => {
                    self.logs.push(line);
                    if self.logs.len() > 300 {
                        self.logs.drain(0..100);
                    }
                }
                WorkerMessage::Progress(value) => self.progress = value.clamp(0.0, 1.0),
                WorkerMessage::Finished(result) => {
                    self.running = false;
                    match result {
                        Ok(path) => {
                            self.progress = 1.0;
                            self.logs
                                .push(format!("Результат сохранён: {}", path.display()));
                        }
                        Err(error) => {
                            self.logs.push(format!("Ошибка: {error}"));
                        }
                    }
                }
            }
        }
    }

    fn draw_main(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add(egui::Image::new((self.logo.id(), Vec2::splat(48.0))));
            ui.add_space(12.0);
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Video Studio")
                        .size(30.0)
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
        ui.add_space(20.0);

        let available = ui.available_width();
        let left_width = (available * 0.58).clamp(360.0, 620.0);
        let mut left_stack_height = 0.0;
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(left_width, ui.available_height()),
                Layout::top_down(Align::Min),
                |ui| {
                    let media = card(ui, |ui| self.draw_media_card(ui));
                    ui.add_space(12.0);
                    card(ui, |ui| self.draw_settings_card(ui));
                    ui.add_space(12.0);
                    let subtitles = card(ui, |ui| self.draw_subtitle_card(ui));
                    left_stack_height = subtitles.bottom() - media.top();
                },
            );
            ui.add_space(12.0);
            ui.allocate_ui_with_layout(
                Vec2::new(
                    (available - left_width - 12.0).max(280.0),
                    ui.available_height(),
                ),
                Layout::top_down(Align::Min),
                |ui| {
                    let preview = card(ui, |ui| self.draw_preview_card(ui));
                    ui.add_space(12.0);
                    let queue = card(ui, |ui| self.draw_queue_card(ui));
                    ui.add_space(12.0);
                    let log_height =
                        (left_stack_height - preview.height() - queue.height() - 24.0).max(0.0);
                    card_with_min_height(ui, log_height, |ui| self.draw_log_card(ui));
                },
            );
        });
    }

    fn draw_media_card(&mut self, ui: &mut egui::Ui) {
        section_title(
            ui,
            "01",
            "Медиафайлы",
            "Исходник, баннер и папка результата",
        );
        ui.add_space(12.0);
        if path_input(
            ui,
            "Исходное видео",
            &mut self.video_path,
            "Выбрать видео…",
            "Обзор…",
        ) {
            self.choose_file("video");
        }
        ui.add_space(16.0);
        if path_input(
            ui,
            "Баннер · необязательно",
            &mut self.banner_path,
            "Добавить графику или ролик",
            "Обзор…",
        ) {
            self.choose_file("banner");
        }
        ui.add_space(16.0);
        if path_input(
            ui,
            "Папка экспорта",
            &mut self.output_folder,
            "Куда сохранить результат",
            "Папка…",
        ) {
            self.choose_folder();
        }
    }

    fn draw_settings_card(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "02", "Обработка", "Формат, нарезка и оформление");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Количество частей").size(11.0).color(MUTED));
            ui.add(egui::DragValue::new(&mut self.parts).range(1..=100));
            ui.label(
                RichText::new(if self.parts == 1 {
                    "Без нарезки"
                } else {
                    "частей на выходе"
                })
                .size(10.0)
                .color(MUTED),
            );
        });
        ui.add_space(10.0);
        ui.label(
            RichText::new("Фон вертикального кадра")
                .size(11.0)
                .color(MUTED),
        );
        ui.horizontal(|ui| {
            selectable_chip(ui, &mut self.background, BackgroundMode::Blur, "Размытие");
            selectable_chip(ui, &mut self.background, BackgroundMode::Black, "Чёрный");
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Скорость").size(11.0).color(MUTED));
            let slider_width = (ui.available_width() - 70.0).max(100.0);
            ui.add_sized(
                Vec2::new(slider_width, 32.0),
                egui::Slider::new(&mut self.speed, 1.0..=2.0)
                    .step_by(0.05)
                    .show_value(false),
            );
            ui.label(
                RichText::new(format!("{:.2}×", self.speed))
                    .color(TEXT)
                    .strong(),
            );
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Заголовок").size(11.0).color(MUTED));
            ui.add(
                egui::TextEdit::singleline(&mut self.header)
                    .hint_text(RichText::new("Текст сверху…").color(INPUT_HINT))
                    .text_color(INPUT_TEXT)
                    .desired_width(f32::INFINITY),
            );
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Подвал").size(11.0).color(MUTED));
            ui.add(
                egui::TextEdit::singleline(&mut self.footer)
                    .hint_text(RichText::new("Текст снизу…").color(INPUT_HINT))
                    .text_color(INPUT_TEXT)
                    .desired_width(f32::INFINITY),
            );
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Цвет текста").size(11.0).color(MUTED));
            ui.color_edit_button_srgba(&mut self.text_color);
            ui.checkbox(&mut self.text_outline, RichText::new("Обводка").color(TEXT));
            ui.label(RichText::new("Цвет обводки").size(11.0).color(MUTED));
            ui.color_edit_button_srgba(&mut self.text_outline_color);
        });
    }

    fn draw_subtitle_card(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            section_title(
                ui,
                "03",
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
                ui.horizontal(|ui| {
                    let width = (ui.available_width() * 0.5 - 45.0).max(80.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.whisper_exe)
                            .hint_text(RichText::new("Путь к whisper-cli.exe").color(INPUT_HINT))
                            .text_color(INPUT_TEXT)
                            .desired_width(width),
                    );
                    if ui
                        .add(
                            egui::Button::new(RichText::new("CLI…").color(INPUT_TEXT))
                                .fill(Color32::WHITE),
                        )
                        .clicked()
                    {
                        self.choose_whisper();
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.whisper_model)
                            .hint_text(RichText::new("Путь к модели Whisper").color(INPUT_HINT))
                            .text_color(INPUT_TEXT)
                            .desired_width(width),
                    );
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Модель…").color(INPUT_TEXT))
                                .fill(Color32::WHITE),
                        )
                        .clicked()
                    {
                        self.choose_model();
                    }
                });
            } else {
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - 60.0).max(80.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.subtitle_path)
                            .hint_text(RichText::new("Файл .srt или .ass").color(INPUT_HINT))
                            .text_color(INPUT_TEXT)
                            .desired_width(width),
                    );
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Обзор…").color(INPUT_TEXT))
                                .fill(Color32::WHITE),
                        )
                        .clicked()
                    {
                        self.choose_file("subtitle");
                    }
                });
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new("Цвет субтитров").size(11.0).color(MUTED));
                ui.color_edit_button_srgba(&mut self.subtitle_color);
                ui.checkbox(
                    &mut self.subtitle_outline,
                    RichText::new("Обводка").color(TEXT),
                );
                ui.label(RichText::new("Цвет обводки").size(11.0).color(MUTED));
                ui.color_edit_button_srgba(&mut self.subtitle_outline_color);
            });
        }
    }

    fn draw_preview_card(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "ПРЕДПРОСМОТР", "", "Вертикальный формат · 9:16");
        ui.add_space(12.0);
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 238.0), egui::Sense::hover());
        ui.painter()
            .rect_filled(rect, 14.0, Color32::from_rgb(12, 14, 19));
        ui.painter()
            .rect_stroke(rect, 14.0, Stroke::new(1.0_f32, PANEL_LIGHT));
        let preview = egui::Rect::from_center_size(rect.center(), Vec2::new(128.0, 224.0));
        ui.painter()
            .rect_filled(preview, 9.0, Color32::from_rgb(45, 50, 62));
        if self.background == BackgroundMode::Blur {
            ui.painter().rect_filled(
                egui::Rect::from_center_size(preview.center(), Vec2::new(128.0, 224.0)),
                9.0,
                Color32::from_rgba_unmultiplied(88, 75, 120, 55),
            );
        }
        let inset = egui::Rect::from_center_size(preview.center(), Vec2::new(116.0, 152.0));
        ui.painter()
            .rect_filled(inset, 4.0, Color32::from_rgb(77, 85, 101));
        ui.painter().circle_filled(
            egui::pos2(inset.center().x, inset.center().y - 30.0),
            19.0,
            Color32::from_rgb(122, 132, 151),
        );
        ui.painter().rect_filled(
            egui::Rect::from_center_size(
                egui::pos2(inset.center().x, inset.center().y + 28.0),
                Vec2::new(55.0, 55.0),
            ),
            18.0,
            Color32::from_rgb(122, 132, 151),
        );
        ui.painter().text(
            egui::pos2(preview.center().x, preview.bottom() - 24.0),
            egui::Align2::CENTER_CENTER,
            if self.video_path.is_empty() {
                "ДОБАВЬТЕ ВИДЕО"
            } else {
                "ПРЕВЬЮ 9:16"
            },
            egui::FontId::proportional(9.0),
            Color32::from_rgb(220, 224, 232),
        );
        if !self.header.is_empty() {
            ui.painter().text(
                egui::pos2(preview.center().x, preview.top() + 16.0),
                egui::Align2::CENTER_CENTER,
                self.header.chars().take(20).collect::<String>(),
                egui::FontId::proportional(9.0),
                Color32::WHITE,
            );
        }
    }

    fn draw_queue_card(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "ЭКСПОРТ", "", "Обработка выполняется в фоне");
        ui.add_space(10.0);
        let progress = ui.add(
            egui::ProgressBar::new(self.progress)
                .desired_height(30.0)
                .animate(self.running),
        );
        ui.painter().text(
            progress.rect.center(),
            egui::Align2::CENTER_CENTER,
            format!("{:.0}%", self.progress * 100.0),
            egui::FontId::proportional(11.0),
            INPUT_TEXT,
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if self.running {
                    "В работе"
                } else {
                    "Ожидает запуска"
                })
                .color(if self.running { GREEN } else { MUTED }),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let button = egui::Button::new(
                    RichText::new(if self.running {
                        "ОБРАБОТКА…"
                    } else {
                        "▶   СОЗДАТЬ ВИДЕО"
                    })
                    .strong(),
                )
                .fill(ACCENT)
                .min_size(Vec2::new(172.0, 38.0));
                if ui.add_enabled(!self.running, button).clicked() {
                    self.start();
                }
            });
        });
    }

    fn draw_log_card(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "ЖУРНАЛ", "", "Сообщения текущей сессии");
        ui.add_space(8.0);
        for entry in self.logs.iter().rev().take(4).rev() {
            ui.label(RichText::new(entry).size(10.0).color(MUTED));
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker();
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(BG)
                    .inner_margin(egui::Margin::symmetric(32.0, 28.0)),
            )
            .show(ctx, |ui| {
                self.draw_main(ui);
            });
        if self.running {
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
    ctx.set_zoom_factor(1.2);

    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = Color32::WHITE;
    visuals.panel_fill = BG;
    visuals.extreme_bg_color = Color32::WHITE;
    visuals.faint_bg_color = PANEL_LIGHT;
    visuals.widgets.noninteractive.bg_fill = PANEL;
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
        state.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(187, 193, 205));
        state.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(25, 28, 35));
    }
    visuals.selection.bg_fill = Color32::from_rgb(225, 221, 255);
    visuals.override_text_color = None;
    visuals.window_rounding = egui::Rounding::same(12.0);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(12.0, 8.0);
    style.spacing.button_padding = Vec2::new(10.0, 6.0);
    style.spacing.interact_size = Vec2::new(36.0, 32.0);
    ctx.set_style(style);
}

fn load_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../icon.png"))
        .expect("The embedded icon.png must be a valid PNG")
}

fn card(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) -> egui::Rect {
    card_with_min_height(ui, 0.0, content)
}

fn card_with_min_height(
    ui: &mut egui::Ui,
    min_height: f32,
    content: impl FnOnce(&mut egui::Ui),
) -> egui::Rect {
    egui::Frame::none()
        .fill(PANEL)
        .rounding(egui::Rounding::same(12.0))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(37, 43, 53)))
        .inner_margin(egui::Margin::same(12.0))
        .show(ui, |ui| {
            if min_height > 0.0 {
                ui.set_min_height((min_height - 24.0).max(0.0));
            }
            content(ui);
        })
        .response
        .rect
}

fn section_title(ui: &mut egui::Ui, number: &str, title: &str, subtitle: &str) {
    ui.horizontal(|ui| {
        if !title.is_empty() {
            ui.label(RichText::new(number).size(10.0).strong().color(ACCENT));
            ui.vertical(|ui| {
                ui.label(RichText::new(title).size(14.0).strong().color(TEXT));
                if !subtitle.is_empty() {
                    ui.label(RichText::new(subtitle).size(10.0).color(MUTED));
                }
            });
        } else {
            ui.vertical(|ui| {
                ui.label(RichText::new(number).size(10.0).strong().color(ACCENT));
                if !subtitle.is_empty() {
                    ui.label(RichText::new(subtitle).size(10.0).color(MUTED));
                }
            });
        }
    });
}

fn path_input(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut String,
    hint: &str,
    button_label: &str,
) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(11.0).color(MUTED));
        let width = (ui.available_width() - 60.0).max(80.0);
        ui.add(
            egui::TextEdit::singleline(value)
                .hint_text(RichText::new(hint).color(INPUT_HINT))
                .text_color(INPUT_TEXT)
                .desired_width(width),
        );
        clicked = ui
            .add(
                egui::Button::new(RichText::new(button_label).size(11.0).color(INPUT_TEXT))
                    .fill(Color32::WHITE),
            )
            .clicked();
    });
    clicked
}

fn selectable_chip(
    ui: &mut egui::Ui,
    selected: &mut BackgroundMode,
    value: BackgroundMode,
    text: &str,
) {
    let is_selected = *selected == value;
    let button = egui::Button::new(RichText::new(text).size(11.0).color(INPUT_TEXT).strong())
        .fill(Color32::WHITE)
        .stroke(Stroke::new(
            1.0_f32,
            if is_selected {
                ACCENT
            } else {
                Color32::from_rgb(187, 193, 205)
            },
        ))
        .rounding(7.0);
    if ui.add(button).clicked() {
        *selected = value;
    }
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
    let filter = match background {
        BackgroundMode::Blur => {
            "[0:v]scale=1080:1920:force_original_aspect_ratio=increase,crop=1080:1920,boxblur=20:10[bg];[0:v]scale=1080:1920:force_original_aspect_ratio=decrease[fg];[bg][fg]overlay=(W-w)/2:(H-h)/2:shortest=1,setsar=1[v]"
        }
        BackgroundMode::Black => {
            "color=c=black:s=1080x1920:r=30[bg];[0:v]scale=1080:1920:force_original_aspect_ratio=decrease[fg];[bg][fg]overlay=(W-w)/2:(H-h)/2:shortest=1,setsar=1[v]"
        }
    };
    run_command(
        Command::new("ffmpeg")
            .args(["-y", "-i"])
            .arg(input)
            .args(["-filter_complex", filter, "-map", "[v]", "-map", "0:a?"])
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
            .with_maximized(true)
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
    use super::{color_to_ass, color_to_ffmpeg, shift_ass, shift_srt};
    use eframe::egui::Color32;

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
