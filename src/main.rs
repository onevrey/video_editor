#![windows_subsystem = "windows"]
mod censor;
mod process;
mod uploaders;
mod zalipalki;

use eframe::egui::{self, Align, Color32, Layout, RichText, Stroke, Vec2};
use process::hidden_command;
use std::{
    collections::HashMap,
    fs,
    fs::OpenOptions,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use zalipalki::render::Renderer as ZalipalkaRenderer;
use zalipalki::sim::{
    background_tint, Kind as ZalipalkaKind, Params as ZalipalkaParams, Rng as ZalipalkaRng,
    Sim as ZalipalkaSim, SQUARE_VIEW_TOP,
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
/// Частота кадров настоящего видео в телефоне «Вид видео» (в секундах исходника).
const PREVIEW_VIDEO_FPS: f64 = 30.0;
const VIDEO_BLUR_WIDTH: usize = 135;
const VIDEO_BLUR_HEIGHT: usize = 240;
/// Серый цвет вырезанных фрагментов на шкале.
const CUT_GRAY: Color32 = Color32::from_rgb(112, 117, 130);
const PREVIEW_TEXT_LINE_LIMIT: usize = 15;
const HEADER_TEXT_LIMIT: usize = 60;
const FOOTER_TEXT_LIMIT: usize = 15;
const CENTER_TEXT_LIMIT: usize = 60;
const SUBTITLE_WRAP_TARGET: usize = 30;
const SUBTITLE_MAX_LINE: usize = 40;
const SUBTITLE_LINE_HEIGHT: f64 = 56.0;
const SUBTITLE_TOP_Y: f64 = 1360.0;
const SUBTITLE_BASELINE_OFFSET: f64 = 28.0;
const MAX_LOG_LINES: usize = 10_500;
const LOG_KEEP_LINES: usize = 9_000;
const MAX_PARTS: usize = 10;
/// Максимум роликов в очереди.
const MAX_QUEUE_ITEMS: usize = 100;
const QUEUE_TAB_WIDTH: f32 = 36.0;
const QUEUE_TAB_HEIGHT: f32 = 28.0;
const PREVIEW_TIMEOUT_SECS: u64 = 20;
const ZALIPALKA_SIM_SIZE: usize = 337;
const ZALIPALKA_GIF_SIZE: u32 = 96;
const ZALIPALKA_OUTPUT_SIZE: u32 = 360;
const ZALIPALKA_CORNER_RADIUS: f32 = 18.0;
const ZALIPALKA_OUTPUT_BOTTOM_MARGIN: f64 = 36.0;
/// Ширина залипалки в превью: в 1.5 раза меньше прежних 50% кадра.
const ZALIPALKA_WIDTH_SHARE: f32 = 0.5 / 1.5;
const ZALIPALKA_BOTTOM_MARGIN_SHARE: f32 = 36.0 / 1920.0;
const ZALIPALKA_FPS: u32 = 30;
/// Верхний предел вкладок-повторов, чтобы очень длинное видео не плодило
/// тысячи настроек. Остаток ролика доигрывается последним повтором.
const MAX_ZALIPALKA_RUNS: usize = 60;
/// Плавающая карточка шкалы занимает эту долю ширины окна.
const TIMELINE_WIDTH_FRACTION: f32 = 0.7;
/// Отступ плавающей карточки шкалы от нижнего края окна.
const TIMELINE_BOTTOM_MARGIN: f32 = 12.0;
/// Минимальная длительность видимого участка при максимальном масштабе шкалы.
const TIMELINE_MIN_VISIBLE_SECS: f64 = 4.0;
/// Предел масштаба шкалы.
const TIMELINE_MAX_ZOOM: f64 = 64.0;
const COLOR_PICKER_GAP: f32 = 17.0;
const COLOR_PICKER_HEIGHT: f32 = 160.0;
const PUBLICATION_DESCRIPTION_LIMIT: usize = 1000;
const PUBLICATION_KEYWORDS_LIMIT: usize = 120;
const PREVIEW_TEXT_WORD_LIMIT: usize = 2;
const PREVIEW_CANDIDATE_COUNT: usize = 10;
const PREVIEW_CANDIDATE_WIDTH: u32 = 320;
const BANNER_IMAGE_DISPLAY_SECS: f64 = 3.0;
const BANNER_PAUSE_MAX_SECS: f64 = 30.0;
const WHISPER_MODELS: [&str; 8] = [
    "tiny",
    "base",
    "small",
    "medium",
    "large",
    "large-v2",
    "large-v3",
    "large-v3-turbo",
];
const RECOMMENDED_WHISPER_MODEL: &str = "large-v3";
const FAST_WHISPER_MODEL: &str = "large-v3-turbo";
const GIGAAM_MODELS: [&str; 2] = ["v2_rnnt", "v2_ctc"];
const RECOMMENDED_GIGAAM_MODEL: &str = "v2_rnnt";
const FAST_GIGAAM_MODEL: &str = "v2_ctc";
static PUBLISH_JOB_SEQ: AtomicU64 = AtomicU64::new(0);
static WORKSPACE_JOB_SEQ: AtomicU64 = AtomicU64::new(0);
static PREVIEW_JOB_SEQ: AtomicU64 = AtomicU64::new(0);
static QUEUE_ITEM_SEQ: AtomicU64 = AtomicU64::new(1);

struct AppLogger {
    path: PathBuf,
    line_count: usize,
}

static APP_LOGGER: OnceLock<Mutex<Option<AppLogger>>> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq)]
enum BackgroundMode {
    Blur,
    Black,
    /// Невертикальное видео обрезается по краям до вертикального формата.
    Fullscreen,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum BannerMode {
    /// Баннер зациклен и висит внизу кадра всю нарезку.
    LoopBottom,
    /// Баннер показывается один раз по центру, видео в этот момент на паузе.
    CenterPause,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum PublishVisibility {
    Public,
    Private,
}

impl Default for PublishVisibility {
    fn default() -> Self {
        Self::Public
    }
}

/// Способ публикации выбранной нарезки. «Прислать в телеграм» отправляет
/// готовый ролик через Telegram-бота, «парсер» и «эмулятор» используют
/// браузерных публикаторов площадок.
#[derive(Clone, Copy, Debug, PartialEq)]
enum PublishMode {
    Telegram,
    Parser,
    Emulator,
}

impl Default for PublishMode {
    fn default() -> Self {
        Self::Parser
    }
}

impl PublishMode {
    fn label(self) -> &'static str {
        match self {
            Self::Telegram => "Прислать в телеграм",
            Self::Parser => "Парсер",
            Self::Emulator => "Эмулятор",
        }
    }
}

/// Аккаунт площадки: запись из json-списка аккаунтов TikTok, YouTube или
/// Gemini.
#[derive(Clone, Debug, PartialEq)]
struct PublishAccount {
    /// Стабильный идентификатор внутри площадки (например, `tiktok-1`).
    id: String,
    /// Отображаемое имя аккаунта (обычно имя файла cookies).
    name: String,
    /// Путь к файлу cookies этого аккаунта.
    cookies: String,
}

/// Действие со строкой аккаунта в раскрытом списке выбора аккаунтов.
enum PlatformAccountAction {
    /// Удалить аккаунт по идентификатору.
    Delete(String),
    /// Сохранить новое имя аккаунта.
    Rename { id: String, name: String },
}

/// Черновик переименования аккаунта: имя какого аккаунта сейчас
/// редактируется в раскрытом списке выбора.
#[derive(Clone)]
struct AccountRenameDraft {
    platform: AccountPlatform,
    id: String,
    name: String,
    /// Нужно ли в следующем кадре передать фокус полю ввода.
    focus: bool,
}

/// Настройки публикации на одной площадке: доступ, описание и ключевые слова
/// у TikTok и YouTube Shorts независимые.
#[derive(Clone, PartialEq)]
struct PlatformPublication {
    enabled: bool,
    /// Выбранные аккаунты площадки: ролик публикуется по очереди в каждый.
    accounts: Vec<PublishAccount>,
    visibility: PublishVisibility,
    description: String,
    keywords: String,
    /// Только для TikTok: добавить при публикации рекомендованную музыку.
    add_music: bool,
    /// Аккаунт Telegram для режима «Прислать в телеграм»: @username или ID чата.
    telegram: String,
}

impl Default for PlatformPublication {
    fn default() -> Self {
        Self {
            enabled: false,
            accounts: Vec::new(),
            visibility: PublishVisibility::Public,
            description: String::new(),
            keywords: String::new(),
            add_music: false,
            telegram: String::new(),
        }
    }
}

#[derive(Clone, PartialEq)]
struct PublicationSettings {
    enabled: bool,
    /// Режим публикации нарезки: Telegram, парсер или эмулятор.
    mode: PublishMode,
    /// Общее превью для TikTok и YouTube Shorts (своё у каждой нарезки).
    preview: String,
    /// Надпись на превью, которую Gemini добавляет к картинке.
    preview_text: String,
    /// Ключевые слова для генерации надписи на превью (отдельно от площадок).
    preview_keywords: String,
    /// Фон превью: как заполняется вертикальный кадр, если картинка
    /// горизонтальная. Работает так же, как фон видео в «Обработке».
    preview_background: BackgroundMode,
    tiktok: PlatformPublication,
    youtube: PlatformPublication,
    /// Аккаунты Gemini для догенерации превью; в список публикаций видео
    /// эта площадка не входит.
    gemini: PlatformPublication,
}

impl Default for PublicationSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: PublishMode::Parser,
            preview: String::new(),
            preview_text: String::new(),
            preview_keywords: String::new(),
            preview_background: BackgroundMode::Blur,
            tiktok: PlatformPublication::default(),
            youtube: PlatformPublication::default(),
            gemini: PlatformPublication::default(),
        }
    }
}

impl PublicationSettings {
    fn has_any_platform(&self) -> bool {
        self.tiktok.enabled || self.youtube.enabled
    }

    /// Проверяет, что публикация настроена: выбрана хотя бы одна площадка и
    /// для каждой включённой площадки отмечен хотя бы один аккаунт (или указан
    /// аккаунт Telegram в режиме «Прислать в телеграм»).
    fn platform_account_error(&self) -> Option<&'static str> {
        if !self.enabled {
            return None;
        }
        if !self.has_any_platform() {
            return Some("Публикация включена, но не выбрана ни одна платформа");
        }
        if self.mode == PublishMode::Telegram {
            if self.tiktok.enabled {
                match telegram_account_problem(&self.tiktok.telegram) {
                    Some(TelegramAccountProblem::Missing) => {
                        return Some(
                            "Публикация включена, но не указан аккаунт Telegram для TikTok",
                        );
                    }
                    Some(TelegramAccountProblem::Invalid) => {
                        return Some(
                            "Аккаунт Telegram для TikTok указан неверно: введите @username или числовой ID",
                        );
                    }
                    None => {}
                }
            }
            if self.youtube.enabled {
                match telegram_account_problem(&self.youtube.telegram) {
                    Some(TelegramAccountProblem::Missing) => {
                        return Some(
                            "Публикация включена, но не указан аккаунт Telegram для YouTube Shorts",
                        );
                    }
                    Some(TelegramAccountProblem::Invalid) => {
                        return Some(
                            "Аккаунт Telegram для YouTube Shorts указан неверно: введите @username или числовой ID",
                        );
                    }
                    None => {}
                }
            }
            return None;
        }
        if self.tiktok.enabled && self.tiktok.accounts.is_empty() {
            return Some("Публикация включена, но не выбран ни один аккаунт TikTok");
        }
        if self.youtube.enabled && self.youtube.accounts.is_empty() {
            return Some("Публикация включена, но не выбран ни один аккаунт YouTube");
        }
        None
    }

    /// Список загрузок для этой нарезки: каждая выбранная площадка со своими
    /// доступом, описанием и cookies, по одной загрузке на каждый выбранный
    /// аккаунт. Ролик публикуется в них по очереди. В режиме Telegram
    /// браузерные загрузчики не запускаются.
    fn targets(&self) -> Vec<PublishTarget> {
        if !self.enabled || self.mode == PublishMode::Telegram {
            return Vec::new();
        }
        let preview = optional_path(&self.preview);
        let mut targets = Vec::new();
        if self.tiktok.enabled {
            for account in &self.tiktok.accounts {
                targets.push(PublishTarget {
                    platform: UploadPlatform::TikTok,
                    visibility: self.tiktok.visibility,
                    description: self.tiktok.description.trim().to_owned(),
                    cookies: optional_path(&account.cookies),
                    account_id: account.id.clone(),
                    account_name: account.name.clone(),
                    add_music: self.tiktok.add_music,
                    preview: preview.clone(),
                    preview_background: self.preview_background,
                });
            }
        }
        if self.youtube.enabled {
            for account in &self.youtube.accounts {
                targets.push(PublishTarget {
                    platform: UploadPlatform::YouTube,
                    visibility: self.youtube.visibility,
                    description: self.youtube.description.trim().to_owned(),
                    cookies: optional_path(&account.cookies),
                    account_id: account.id.clone(),
                    account_name: account.name.clone(),
                    add_music: false,
                    preview: preview.clone(),
                    preview_background: self.preview_background,
                });
            }
        }
        targets
    }

    /// Получатели Telegram в режиме «Прислать в телеграм»: по одному пакету
    /// на каждую включённую площадку с указанным аккаунтом. Сначала идёт
    /// пакет TikTok (подпись «Видео для TikTok», видео, превью и описание
    /// TikTok), затем пакет YouTube Shorts (подпись «Видео для YouTube Shorts»,
    /// видео, превью и описание YouTube Shorts). Один и тот же получатель
    /// может получить оба пакета по очереди.
    fn telegram_targets(&self) -> Vec<TelegramTarget> {
        if !self.enabled || self.mode != PublishMode::Telegram {
            return Vec::new();
        }
        let preview = selected_preview_path(self);
        let mut targets: Vec<TelegramTarget> = Vec::new();
        for (platform, caption) in [
            (&self.tiktok, "Видео для TikTok"),
            (&self.youtube, "Видео для YouTube Shorts"),
        ] {
            if !platform.enabled {
                continue;
            }
            let Some(chat_id) = telegram_chat_id(&platform.telegram) else {
                continue;
            };
            let description = platform.description.trim();
            let descriptions = if description.is_empty() {
                Vec::new()
            } else {
                vec![description.to_owned()]
            };
            targets.push(TelegramTarget {
                chat_id,
                caption,
                descriptions,
                preview: preview.clone(),
            });
        }
        targets
    }

    fn accounts_mut(&mut self, platform: AccountPlatform) -> &mut Vec<PublishAccount> {
        match platform {
            AccountPlatform::TikTok => &mut self.tiktok.accounts,
            AccountPlatform::YouTube => &mut self.youtube.accounts,
            AccountPlatform::Gemini => &mut self.gemini.accounts,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum UploadPlatform {
    TikTok,
    YouTube,
}

/// Площадка, для аккаунтов которой ведётся отдельный json-список в `json/`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum AccountPlatform {
    TikTok,
    YouTube,
    Gemini,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum GeneratedTextTarget {
    /// Описание выбранной площадки TikTok или YouTube Shorts.
    Platform(UploadPlatform),
    /// Надпись для общего превью нарезки.
    PreviewText,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum PreviewUiAction {
    ToggleMenu,
    ChoosePhoto,
    Generate,
    RegenerateWithGemini,
    GenerateText,
    Clear,
}

impl UploadPlatform {
    fn label(self) -> &'static str {
        match self {
            Self::TikTok => "TikTok",
            Self::YouTube => "YouTube Shorts",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::TikTok => "tiktok",
            Self::YouTube => "youtube",
        }
    }
}

impl AccountPlatform {
    fn label(self) -> &'static str {
        match self {
            Self::TikTok => "TikTok",
            Self::YouTube => "YouTube Shorts",
            Self::Gemini => "Gemini",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::TikTok => "tiktok",
            Self::YouTube => "youtube",
            Self::Gemini => "gemini",
        }
    }

    fn from_upload(platform: UploadPlatform) -> Self {
        match platform {
            UploadPlatform::TikTok => Self::TikTok,
            UploadPlatform::YouTube => Self::YouTube,
        }
    }
}

#[derive(Clone)]
struct PublishTarget {
    platform: UploadPlatform,
    visibility: PublishVisibility,
    description: String,
    cookies: Option<PathBuf>,
    /// Идентификатор и имя аккаунта из списка аккаунтов площадки.
    account_id: String,
    account_name: String,
    add_music: bool,
    preview: Option<PathBuf>,
    /// Как собрать вертикальную обложку из горизонтальной картинки превью.
    preview_background: BackgroundMode,
}

/// Получатель готового ролика в режиме «Прислать в телеграм».
#[derive(Clone, Debug, PartialEq)]
struct TelegramTarget {
    /// @username или числовой ID чата.
    chat_id: String,
    /// Жирная подпись к видео: «Видео для TikTok», «Видео для YouTube Shorts»
    /// или «Видео для TikTok и YouTube Shorts».
    caption: &'static str,
    /// Описания включённых площадок без оформления; отправляются после видео
    /// и превью.
    descriptions: Vec<String>,
    /// Общее превью нарезки, если файл выбран.
    preview: Option<PathBuf>,
}

#[derive(Clone, Default)]
struct PartPublishPlan {
    targets: Vec<PublishTarget>,
    telegram: Vec<TelegramTarget>,
}

#[derive(Clone)]
struct JobConfig {
    input: PathBuf,
    banner: Option<PathBuf>,
    output: PathBuf,
    parts: usize,
    /// Индекс нарезки, которую нужно обработать (с нуля) среди оставшихся.
    selected_part: usize,
    /// На сколько равных отрезков изначально поделён ролик. Не меняется,
    /// когда уже обработанные нарезки убираются из списка.
    segments_total: usize,
    /// Вырезанные из исходника фрагменты. Перед нарезкой они удаляются,
    /// поэтому деление идёт по оставшейся длительности.
    cuts: Vec<CutRange>,
    part_settings: Vec<PartSettings>,
    /// Субтитры ролика, заранее загруженные или извлечённые один раз.
    subtitle_cues: Vec<SubtitleCue>,
    /// План публикации для каждой нарезки (индекс совпадает с номером части).
    publish: Vec<PartPublishPlan>,
    /// Результат собран во временной папке проекта и удаляется после публикации.
    temp_output: bool,
}

#[derive(Clone, PartialEq)]
struct ZalipalkaRun {
    kind: ZalipalkaKind,
    params: ZalipalkaParams,
    palette: usize,
    seed: u64,
}

impl ZalipalkaRun {
    fn new(kind: ZalipalkaKind, part: usize, run: usize) -> Self {
        Self {
            kind,
            params: ZalipalkaParams::defaults(kind),
            palette: zalipalki::preset(kind).palette,
            seed: zalipalki::run_seed(kind, part, run),
        }
    }
}

impl Default for ZalipalkaRun {
    fn default() -> Self {
        Self::new(ZalipalkaKind::Dome, 0, 0)
    }
}

#[derive(Clone, PartialEq)]
struct ZalipalkiSettings {
    enabled: bool,
    /// Одно проигрывание на вкладку. Количество вкладок зависит от
    /// длительности нарезки и интервала перезапуска.
    runs: Vec<ZalipalkaRun>,
    selected_run: usize,
}

impl Default for ZalipalkiSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            runs: vec![ZalipalkaRun::default()],
            selected_run: 0,
        }
    }
}

#[derive(Clone, PartialEq)]
struct PartSettings {
    /// Номер отрезка исходного видео (с нуля) среди `segments_total` равных
    /// отрезков. Он закреплён за нарезкой и не меняется, когда соседние
    /// нарезки обработаны и убраны из списка.
    slot: usize,
    /// Медиафайлы нарезки. Исходное видео и источник субтитров общие для
    /// всех нарезок ролика и хранятся в настройках ролика.
    banner_path: String,
    output_folder: String,
    background: BackgroundMode,
    banner_mode: BannerMode,
    banner_remove_green: bool,
    speed: f32,
    header: String,
    footer: String,
    /// Надпись по центру кадра.
    center: String,
    text_color: Color32,
    text_outline_color: Color32,
    text_outline: bool,
    use_subtitles: bool,
    censor: bool,
    subtitle_color: Color32,
    subtitle_outline_color: Color32,
    subtitle_outline: bool,
    zalipalki: ZalipalkiSettings,
    publication: PublicationSettings,
}

impl Default for PartSettings {
    fn default() -> Self {
        Self {
            slot: 0,
            banner_path: String::new(),
            output_folder: String::new(),
            background: BackgroundMode::Blur,
            banner_mode: BannerMode::LoopBottom,
            banner_remove_green: false,
            speed: 1.0,
            header: String::new(),
            footer: String::new(),
            center: String::new(),
            text_color: Color32::WHITE,
            text_outline_color: Color32::BLACK,
            text_outline: true,
            use_subtitles: false,
            censor: false,
            subtitle_color: Color32::WHITE,
            subtitle_outline_color: Color32::BLACK,
            subtitle_outline: true,
            zalipalki: ZalipalkiSettings::default(),
            publication: PublicationSettings::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum SubtitleSourceMode {
    Whisper,
    GigaAm,
    File,
}

/// Источник субтитров ролика: извлечение моделью Whisper, GigaAM v2 или свой файл.
#[derive(Clone, Debug, PartialEq)]
struct SubtitleSourceSettings {
    mode: SubtitleSourceMode,
    /// Пустая строка — модель Whisper ещё не выбрана.
    model: String,
    /// Пустая строка — модель GigaAM v2 ещё не выбрана.
    gigaam_model: String,
    file: String,
}

impl Default for SubtitleSourceSettings {
    fn default() -> Self {
        Self {
            mode: SubtitleSourceMode::Whisper,
            model: String::new(),
            gigaam_model: String::new(),
            file: String::new(),
        }
    }
}

impl SubtitleSourceSettings {
    /// Запрос на загрузку субтитров. `None`, пока источник не выбран.
    fn request(&self, video_path: &str) -> Option<SubtitleRequest> {
        let input = PathBuf::from(video_path.trim());
        match self.mode {
            SubtitleSourceMode::Whisper => {
                let model = self.model.trim();
                if model.is_empty() || !WHISPER_MODELS.contains(&model) || !input.is_file() {
                    return None;
                }
                Some(SubtitleRequest::Whisper {
                    input,
                    model: model.to_owned(),
                })
            }
            SubtitleSourceMode::GigaAm => {
                let model = self.gigaam_model.trim();
                if model.is_empty() || !GIGAAM_MODELS.contains(&model) || !input.is_file() {
                    return None;
                }
                Some(SubtitleRequest::GigaAm {
                    input,
                    model: model.to_owned(),
                })
            }
            SubtitleSourceMode::File => {
                let file = self.file.trim();
                if file.is_empty() || !Path::new(file).is_file() || !input.is_file() {
                    return None;
                }
                Some(SubtitleRequest::File {
                    input,
                    file: PathBuf::from(file),
                })
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum SubtitleRequest {
    Whisper { input: PathBuf, model: String },
    GigaAm { input: PathBuf, model: String },
    File { input: PathBuf, file: PathBuf },
}

impl SubtitleRequest {
    fn input(&self) -> &Path {
        match self {
            Self::Whisper { input, .. } | Self::GigaAm { input, .. } | Self::File { input, .. } => {
                input
            }
        }
    }

    /// Файл с субтитрами этого источника: извлечённый SRT для модели или
    /// выбранный пользователем файл.
    fn output_path(&self) -> PathBuf {
        match self {
            Self::Whisper { input, model } => extracted_subtitle_path(input, model),
            Self::GigaAm { input, model } => {
                extracted_subtitle_path(input, &format!("gigaam-{model}"))
            }
            Self::File { file, .. } => file.clone(),
        }
    }
}

/// Удаляет извлечённые моделью SRT-файлы одного ролика и очищает его кэш
/// субтитров. Пользовательские файлы субтитров, выбранные вручную, не трогаем.
fn remove_item_subtitles(
    states: &mut HashMap<u64, HashMap<SubtitleRequest, SubtitleState>>,
    item_id: u64,
) {
    let Some(item_states) = states.remove(&item_id) else {
        return;
    };
    for request in item_states.keys() {
        if matches!(
            request,
            SubtitleRequest::Whisper { .. } | SubtitleRequest::GigaAm { .. }
        ) {
            let _ = fs::remove_file(request.output_path());
        }
    }
}

/// То же для всех роликов сразу.
#[cfg(test)]
fn remove_extracted_subtitles(states: &mut HashMap<u64, HashMap<SubtitleRequest, SubtitleState>>) {
    let ids: Vec<u64> = states.keys().copied().collect();
    for id in ids {
        remove_item_subtitles(states, id);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct SubtitleFileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

fn subtitle_file_stamp(path: &Path) -> Option<SubtitleFileStamp> {
    let metadata = fs::metadata(path).ok()?;
    Some(SubtitleFileStamp {
        modified: metadata.modified().ok(),
        len: metadata.len(),
    })
}

/// Постоянный файл субтитров, извлечённых моделью: лежит рядом с видео под
/// именем `<видео>.<модель>.srt`. Его можно отредактировать вручную —
/// приложение подхватит изменения.
fn extracted_subtitle_path(input: &Path, model: &str) -> PathBuf {
    let stem = input
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("video");
    let safe_model = model
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    input.with_file_name(format!("{stem}.{safe_model}.srt"))
}

fn read_subtitle_file_state(path: &Path, file_stamp: Option<SubtitleFileStamp>) -> SubtitleState {
    match read_subtitle_cues(path) {
        Ok(cues) if cues.is_empty() => SubtitleState::Failed {
            error: format!("Файл субтитров не содержит реплик: {}", path.display()),
            file_stamp,
        },
        Ok(cues) => SubtitleState::Ready { cues, file_stamp },
        Err(error) => SubtitleState::Failed { error, file_stamp },
    }
}

#[derive(Clone)]
enum SubtitleState {
    Loading,
    Ready {
        cues: Vec<SubtitleCue>,
        file_stamp: Option<SubtitleFileStamp>,
    },
    Failed {
        error: String,
        file_stamp: Option<SubtitleFileStamp>,
    },
}

impl SubtitleState {
    fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum QueueStatus {
    /// Ролик ещё не обрабатывался или его путь изменили.
    Idle,
    Running,
    Done,
    Failed,
}

/// Настройки одного ролика очереди. У каждого ролика они свои: баннер,
/// количество частей и оформление каждой части.
#[derive(Clone, PartialEq)]
struct VideoSettings {
    /// Сколько нарезок осталось в списке.
    parts: usize,
    /// На сколько равных отрезков изначально поделён ролик.
    segments_total: usize,
    /// Вырезанные из исходника фрагменты (общие для всех нарезок ролика).
    cuts: Vec<CutRange>,
    processing_expanded: bool,
    part_settings: Vec<PartSettings>,
    selected_part: usize,
    /// Источник субтитров общий для всех нарезок ролика: извлекается или
    /// загружается один раз, и изменение действует на все нарезки.
    subtitle_source: SubtitleSourceSettings,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            parts: 1,
            segments_total: 1,
            cuts: Vec::new(),
            processing_expanded: false,
            part_settings: vec![PartSettings::default()],
            selected_part: 0,
            subtitle_source: SubtitleSourceSettings::default(),
        }
    }
}

#[derive(Clone)]
struct QueueItem {
    /// Уникальный номер ролика в сессии — по нему хранятся его субтитры.
    id: u64,
    path: String,
    status: QueueStatus,
    settings: VideoSettings,
}

impl Default for QueueItem {
    fn default() -> Self {
        Self {
            id: QUEUE_ITEM_SEQ.fetch_add(1, Ordering::Relaxed),
            path: String::new(),
            status: QueueStatus::Idle,
            settings: VideoSettings::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct SubtitleCue {
    start: f64,
    end: f64,
    text: String,
}

/// Вырезанный из исходного видео интервал. Время задано в секундах от начала
/// исходника, границы включены в удаляемую часть.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CutRange {
    start: f64,
    end: f64,
}

#[derive(Default)]
struct ZalipalkaGif {
    frames: Option<Vec<zalipalki::GifFrame>>,
    texture: Option<egui::TextureHandle>,
    hover_started: Option<Instant>,
    uploaded_frame: usize,
}

struct App {
    /// Контекст egui: фоновые потоки будят им интерфейс сразу после отправки
    /// результата, иначе он появится на экране только при следующем вводе.
    egui_ctx: egui::Context,
    /// Очередь роликов: каждый элемент обрабатывается по порядку.
    queue: Vec<QueueItem>,
    selected_video: usize,
    parts: usize,
    /// На сколько равных отрезков изначально поделён выбранный ролик.
    segments_total: usize,
    /// Вырезанные фрагменты выбранного ролика.
    cuts: Vec<CutRange>,
    /// Текущее время предпросмотра в секундах исходного видео.
    preview_time_secs: f64,
    preview_playing: bool,
    /// Текущее время для фонового декодера кадров (упакованное f64).
    preview_playhead: Arc<AtomicU64>,
    /// Поколение потока кадров: старые кадры после перемотки игнорируются.
    preview_stream_epoch: Arc<AtomicU64>,
    preview_stream_generation: u64,
    preview_decoder_child: Option<Child>,
    /// Звук предпросмотра включён.
    preview_sound_on: bool,
    /// Процесс воспроизведения звука предпросмотра (ffplay).
    preview_audio_child: Option<PreviewAudioProcess>,
    /// Скорость, с которой запущен текущий процесс звука.
    preview_audio_speed: f32,
    /// Сообщение об отсутствии ffplay уже показано (чтобы не повторять его).
    ffplay_missing_reported: bool,
    preview_frame_dimensions: Option<(usize, usize)>,
    preview_last_stream_started_at: Instant,
    preview_last_tick: Instant,
    pending_seek_target: Option<f64>,
    video_frame_texture: Option<egui::TextureHandle>,
    video_blur_texture: Option<egui::TextureHandle>,
    video_frame_time: f64,
    timeline_dragging: bool,
    /// Масштаб шкалы времени (1 — вся шкала по ширине карточки).
    timeline_zoom: f32,
    /// Горизонтальная прокрутка увеличенной шкалы, в точках.
    timeline_scroll_x: f32,
    /// Высота плавающей карточки шкалы: на неё страница удлиняется внизу.
    timeline_card_height: f32,
    /// Первая точка вырезаемого вручную фрагмента на шкале (секунды исходника).
    pending_cut_start: Option<f64>,
    /// Режим возврата: клик по серому фрагменту шкалы восстанавливает его.
    restore_mode: bool,
    part_settings: Vec<PartSettings>,
    selected_part: usize,
    subtitle_source: SubtitleSourceSettings,
    /// Загруженные/извлечённые субтитры: для каждого ролика хранятся все
    /// выбранные источники (модель/файл), чтобы повторно их не загружать.
    subtitle_states: HashMap<u64, HashMap<SubtitleRequest, SubtitleState>>,
    running: bool,
    /// Индекс ролика очереди, который обрабатывается прямо сейчас.
    running_item: Option<usize>,
    /// Ролик (его `id`) и отрезок (`slot`), которые обрабатываются сейчас.
    /// После успешной обработки и публикации они убираются из списка.
    running_target: Option<(u64, usize)>,
    progress: f32,
    logo: egui::TextureHandle,
    preview_texture: Option<egui::TextureHandle>,
    preview_blur_texture: Option<egui::TextureHandle>,
    banner_preview_texture: Option<egui::TextureHandle>,
    banner_preview_keyed_texture: Option<egui::TextureHandle>,
    banner_source_size: Option<Vec2>,
    preview_generation: u64,
    banner_preview_generation: u64,
    preview_loading: bool,
    preview_deadline: Option<Instant>,
    failed: bool,
    color_picker_position: Option<egui::Pos2>,
    last_viewport_offset: Vec2,
    last_viewport_origin: egui::Pos2,
    log_message: String,
    receiver: Option<Receiver<WorkerMessage>>,
    sender: Sender<WorkerMessage>,
    zalipalka_sim: ZalipalkaSim,
    zalipalka_renderer: ZalipalkaRenderer,
    zalipalka_rgba: Vec<u8>,
    zalipalka_texture: Option<egui::TextureHandle>,
    /// Симуляция залипалки на паузе. Включается на паузу при активации
    /// залипалок, запускается кнопкой.
    zalipalka_paused: bool,
    processing_expanded: bool,
    zalipalka_preset_textures: Vec<egui::TextureHandle>,
    zalipalka_gif_receiver: Receiver<(usize, Vec<zalipalki::GifFrame>)>,
    zalipalka_gifs: Vec<ZalipalkaGif>,
    zalipalka_built: Option<(usize, usize, ZalipalkaRun)>,
    /// Длительность выбранного видео, сек. Нужна, чтобы понять, сколько раз
    /// залипалка успеет проиграться в каждой нарезке.
    video_duration_secs: Option<f64>,
    description_generating: Option<GeneratedTextTarget>,
    description_request_id: u64,
    /// Локальная модель ищет заставку и рекламу: кандидатов по субтитрам
    /// проверяет по кадрам и отдельно смотрит кадры участков без текста.
    intro_generating: bool,
    intro_request_id: u64,
    preview_generating: bool,
    preview_request_id: u64,
    preview_menu_open: bool,
    preview_image_texture: Option<egui::TextureHandle>,
    /// Горизонтальное превью с размытыми полосами сверху и снизу.
    preview_image_blur_texture: Option<egui::TextureHandle>,
    preview_image_path: Option<PathBuf>,
    /// Аккаунты публикации из json-списков: TikTok, YouTube и Gemini.
    tiktok_accounts: Vec<PublishAccount>,
    youtube_accounts: Vec<PublishAccount>,
    gemini_accounts: Vec<PublishAccount>,
    /// Открытый в карточке публикации список выбора аккаунтов.
    account_picker: Option<AccountPlatform>,
    /// Аккаунт, имя которого сейчас редактируется в списке выбора.
    account_rename: Option<AccountRenameDraft>,
}

enum WorkerMessage {
    Log(String),
    Progress(f32),
    /// Началась обработка ролика с указанным индексом в очереди.
    ItemStarted(usize),
    ItemFinished(usize, Result<PathBuf, String>),
    /// Фоновая загрузка/извлечение субтитров ролика завершилась.
    SubtitlesReady {
        item_id: u64,
        request: SubtitleRequest,
        result: Result<Vec<SubtitleCue>, String>,
    },
    /// Фоновая генерация описания площадки или текста для превью через Qwen
    /// завершилась.
    DescriptionReady {
        request_id: u64,
        item_id: u64,
        /// Стабильный номер нарезки (`PartSettings::slot`), для которой шёл запрос.
        part_slot: usize,
        target: GeneratedTextTarget,
        result: Result<String, String>,
    },
    /// Фоновая генерация превью через Qwen завершилась.
    PreviewImageReady {
        request_id: u64,
        item_id: u64,
        /// Стабильный номер нарезки (`PartSettings::slot`), для которой шёл запрос.
        part_slot: usize,
        result: Result<PathBuf, String>,
    },
    /// Gemini вернул итоговую картинку, и она скачана: она становится превью.
    GeminiPreviewReady {
        item_id: u64,
        /// Стабильный номер нарезки (`PartSettings::slot`), для которой шёл запрос.
        part_slot: usize,
        path: PathBuf,
    },
    /// Локальная модель нашла заставки и рекламные вставки: кандидаты по
    /// субтитрам подтверждены кадрами, плюс проверены участки без текста.
    IntroReady {
        request_id: u64,
        item_id: u64,
        result: Result<Vec<CutRange>, String>,
        /// Сбои отдельных запросов (в том числе нехватка токенов): поиск при
        /// этом продолжился, но их нужно показать пользователю.
        warnings: Vec<String>,
    },
    /// Очередь обработана полностью.
    QueueFinished {
        total: usize,
        failed: usize,
    },
    PreviewReady(u64, Result<PreviewFrame, String>),
    /// Кадр настоящего видео для телефона «Вид видео».
    VideoFrame {
        generation: u64,
        time_secs: f64,
        width: usize,
        height: usize,
        rgba: Vec<u8>,
    },
    VideoStreamEnded {
        generation: u64,
    },
    BannerPreviewReady(u64, Result<BannerPreviewFrame, String>),
}

struct ProgressReporter<'a> {
    tx: &'a Sender<WorkerMessage>,
    value: f32,
}

impl<'a> ProgressReporter<'a> {
    fn new(tx: &'a Sender<WorkerMessage>) -> Self {
        Self { tx, value: 0.0 }
    }

    fn report(&mut self, value: f32) {
        let next = value.clamp(0.0, 1.0);
        if next > self.value {
            self.value = next;
            let _ = self.tx.send(WorkerMessage::Progress(next));
        }
    }
}

struct PreviewFrame {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    blurred_screen: Option<Vec<u8>>,
    duration_secs: f64,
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
        // Убираем временные файлы, оставшиеся после предыдущего запуска.
        cleanup_app_temp_files();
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
        let initial_message = if media_tools_available {
            "Студия готова к работе."
        } else {
            "Установите FFmpeg и добавьте ffmpeg/ffprobe в PATH."
        };
        let zalipalka_preset_textures = zalipalki::PRESETS
            .iter()
            .enumerate()
            .map(|(index, preset)| {
                let decoded = image::load_from_memory(zalipalki::still_image(preset.kind))
                    .expect("Встроенная картинка пресета залипалки должна читаться");
                let rgba = image::imageops::resize(
                    &decoded.to_rgba8(),
                    ZALIPALKA_SIM_SIZE as u32,
                    ZALIPALKA_SIM_SIZE as u32,
                    image::imageops::FilterType::Triangle,
                );
                let color_image = egui::ColorImage::from_rgba_unmultiplied(
                    [ZALIPALKA_SIM_SIZE, ZALIPALKA_SIM_SIZE],
                    rgba.as_raw(),
                );
                cc.egui_ctx.load_texture(
                    format!("zalipalka-preset-{index}"),
                    color_image,
                    egui::TextureOptions::LINEAR,
                )
            })
            .collect();
        let (zalipalka_gif_sender, zalipalka_gif_receiver) = mpsc::channel();
        for (index, preset) in zalipalki::PRESETS.iter().enumerate() {
            let sender = zalipalka_gif_sender.clone();
            let repaint = cc.egui_ctx.clone();
            let kind = preset.kind;
            thread::spawn(move || {
                let frames = zalipalki::decode_gif(kind, ZALIPALKA_GIF_SIZE).unwrap_or_default();
                let _ = sender.send((index, frames));
                repaint.request_repaint();
            });
        }
        let default_kind = ZalipalkaKind::Dome;
        let default_params = ZalipalkaParams::defaults(default_kind);
        let default_palette = zalipalki::preset(default_kind).palette;
        let zalipalka_sim = ZalipalkaSim::new(default_kind, default_params, default_palette, None);
        let zalipalka_renderer = ZalipalkaRenderer::new_cropped(
            ZALIPALKA_SIM_SIZE,
            ZALIPALKA_SIM_SIZE,
            background_tint(default_kind, default_palette),
            SQUARE_VIEW_TOP,
        );
        let mut app = Self {
            queue: vec![QueueItem::default()],
            selected_video: 0,
            parts: 1,
            segments_total: 1,
            cuts: Vec::new(),
            preview_time_secs: 0.0,
            preview_playing: true,
            preview_playhead: Arc::new(AtomicU64::new(0.0_f64.to_bits())),
            preview_stream_epoch: Arc::new(AtomicU64::new(0)),
            preview_stream_generation: 0,
            preview_decoder_child: None,
            preview_sound_on: true,
            preview_audio_child: None,
            preview_audio_speed: 0.0,
            ffplay_missing_reported: false,
            preview_frame_dimensions: None,
            preview_last_stream_started_at: Instant::now(),
            preview_last_tick: Instant::now(),
            pending_seek_target: None,
            video_frame_texture: None,
            video_blur_texture: None,
            video_frame_time: 0.0,
            timeline_dragging: false,
            timeline_zoom: 1.0,
            timeline_scroll_x: 0.0,
            timeline_card_height: 0.0,
            pending_cut_start: None,
            restore_mode: false,
            part_settings: vec![PartSettings::default()],
            selected_part: 0,
            subtitle_source: SubtitleSourceSettings::default(),
            subtitle_states: HashMap::new(),
            running: false,
            running_item: None,
            running_target: None,
            progress: 0.0,
            log_message: String::new(),
            logo,
            preview_texture: None,
            preview_blur_texture: None,
            banner_preview_texture: None,
            banner_preview_keyed_texture: None,
            banner_source_size: None,
            preview_generation: 0,
            banner_preview_generation: 0,
            preview_loading: false,
            preview_deadline: None,
            failed: false,
            color_picker_position: None,
            last_viewport_offset: Vec2::ZERO,
            last_viewport_origin: egui::Pos2::ZERO,
            receiver: Some(receiver),
            egui_ctx: cc.egui_ctx.clone(),
            sender,
            zalipalka_sim,
            zalipalka_renderer,
            zalipalka_rgba: vec![0; ZALIPALKA_SIM_SIZE * ZALIPALKA_SIM_SIZE * 4],
            zalipalka_texture: None,
            zalipalka_paused: true,
            processing_expanded: false,
            zalipalka_preset_textures,
            zalipalka_gif_receiver,
            zalipalka_gifs: (0..zalipalki::PRESET_COUNT)
                .map(|_| ZalipalkaGif::default())
                .collect(),
            zalipalka_built: None,
            video_duration_secs: None,
            description_generating: None,
            description_request_id: 0,
            intro_generating: false,
            intro_request_id: 0,
            preview_generating: false,
            preview_request_id: 0,
            preview_menu_open: false,
            preview_image_texture: None,
            preview_image_blur_texture: None,
            preview_image_path: None,
            tiktok_accounts: load_publish_accounts(AccountPlatform::TikTok),
            youtube_accounts: load_publish_accounts(AccountPlatform::YouTube),
            gemini_accounts: load_publish_accounts(AccountPlatform::Gemini),
            account_picker: None,
            account_rename: None,
        };
        app.set_log_message(initial_message);
        app
    }

    fn current_part(&self) -> &PartSettings {
        let index = self
            .selected_part
            .min(self.part_settings.len().saturating_sub(1));
        &self.part_settings[index]
    }

    fn current_part_mut(&mut self) -> &mut PartSettings {
        let index = self
            .selected_part
            .min(self.part_settings.len().saturating_sub(1));
        &mut self.part_settings[index]
    }

    fn source_video_selected(&self) -> bool {
        let path = self
            .queue
            .get(self.selected_video_index())
            .map(|item| item.path.trim())
            .unwrap_or("");
        !path.is_empty()
            && Path::new(path).is_file()
            && self.preview_loading == false
            && self.preview_texture.is_some()
            && self.video_duration_secs.is_some()
    }

    fn selected_source_file_exists(&self) -> bool {
        let path = self
            .queue
            .get(self.selected_video_index())
            .map(|item| item.path.trim())
            .unwrap_or("");
        !path.is_empty() && Path::new(path).is_file()
    }

    /// Путь превью, который сейчас показывается на правом телефоне и
    /// встраивается в ролик: своя настройка выбранной нарезки.
    fn current_publication_preview_path(&self) -> Option<PathBuf> {
        selected_preview_path(&self.current_part().publication)
    }

    fn cancel_preview_generation(&mut self) {
        self.preview_request_id = self.preview_request_id.wrapping_add(1);
        self.preview_generating = false;
    }

    /// Отменяет ожидание результата генерации текста: ответ прежнего запроса
    /// будет проигнорирован по номеру запроса, а кнопки снова станут активны.
    fn cancel_text_generation(&mut self) {
        if self.description_generating.is_some() {
            self.description_request_id = self.description_request_id.wrapping_add(1);
            self.description_generating = None;
        }
    }

    fn sync_preview_image_texture(&mut self, ctx: &egui::Context) {
        let target = self.current_publication_preview_path();
        if self.preview_image_path == target {
            return;
        }
        self.preview_image_path = target.clone();
        self.preview_image_texture = None;
        self.preview_image_blur_texture = None;
        let Some(path) = target else {
            return;
        };
        match image::open(&path) {
            Ok(image) => {
                let rgba = image.to_rgba8();
                let color_image = egui::ColorImage::from_rgba_unmultiplied(
                    [rgba.width() as usize, rgba.height() as usize],
                    rgba.as_raw(),
                );
                self.preview_image_texture = Some(ctx.load_texture(
                    "publication-preview",
                    color_image,
                    egui::TextureOptions::LINEAR,
                ));
                if rgba.width() >= rgba.height() {
                    self.preview_image_blur_texture = Some(ctx.load_texture(
                        "publication-preview-blur",
                        blurred_cover_image(&rgba),
                        egui::TextureOptions::LINEAR,
                    ));
                }
            }
            Err(error) => {
                self.set_log_message(format!(
                    "Не удалось открыть превью {}: {error}",
                    path.display()
                ));
            }
        }
    }

    fn toggle_preview_menu(&mut self) {
        self.preview_menu_open = !self.preview_menu_open;
    }

    fn choose_preview_photo(&mut self) {
        self.preview_menu_open = false;
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Изображения", &["png", "jpg", "jpeg", "webp", "bmp"])
            .pick_file()
        else {
            return;
        };
        let part_index = self
            .selected_part
            .min(self.part_settings.len().saturating_sub(1));
        if let Some(previous) = self.part_settings.get(part_index) {
            remove_generated_preview(&previous.publication.preview);
        }
        let Some(part) = self.part_settings.get_mut(part_index) else {
            return;
        };
        part.publication.preview = path.to_string_lossy().into_owned();
        if self.preview_generating {
            self.cancel_preview_generation();
        }
        self.sync_current_video_settings();
        self.set_log_message(format!("Превью выбрано: {}", path.display()));
    }

    fn clear_preview(&mut self) {
        let part_index = self
            .selected_part
            .min(self.part_settings.len().saturating_sub(1));
        if let Some(part) = self.part_settings.get_mut(part_index) {
            remove_generated_preview(&part.publication.preview);
            part.publication.preview.clear();
        }
        if self.preview_generating {
            self.cancel_preview_generation();
        }
        self.preview_menu_open = false;
        self.sync_current_video_settings();
        self.set_log_message("Превью удалено.".to_owned());
    }

    fn start_preview_generation(&mut self) {
        if self.preview_generating {
            self.set_log_message("Генерация превью уже идёт — дождитесь её окончания.".to_owned());
            return;
        }
        let item_index = self.selected_video_index();
        let Some(item) = self.queue.get(item_index) else {
            return;
        };
        let raw_input = item.path.trim();
        if raw_input.is_empty() {
            self.set_log_message(
                "Сначала выберите исходное видео для генерации превью.".to_owned(),
            );
            return;
        }
        let input = PathBuf::from(raw_input);
        if !input.is_file() {
            self.set_log_message("Исходное видео не найдено — превью не сгенерировать.".to_owned());
            return;
        }
        let item_id = item.id;
        let part_index = self
            .selected_part
            .min(self.part_settings.len().saturating_sub(1));
        let Some(part) = self.part_settings.get(part_index).cloned() else {
            return;
        };
        let part_slot = part.slot;
        let segments_total = self.segments_total.max(self.parts).max(part.slot + 1);
        let cuts = self.cuts.clone();

        self.preview_request_id = self.preview_request_id.wrapping_add(1);
        let request_id = self.preview_request_id;
        self.preview_generating = true;
        self.preview_menu_open = false;
        self.set_log_message(
            "Генерирую превью: беру 10 случайных кадров из выбранной нарезки исходного видео, Qwen3.5-9B выбирает лучший…".to_owned(),
        );
        let tx = self.sender.clone();
        let repaint = self.egui_ctx.clone();
        thread::spawn(move || {
            let result = generate_qwen_preview(&input, &part, segments_total, &cuts, &tx);
            let _ = tx.send(WorkerMessage::PreviewImageReady {
                request_id,
                item_id,
                part_slot,
                result,
            });
            repaint.request_repaint();
        });
    }

    /// Открывает Gemini под выбранным аккаунтом, прикрепляет готовое превью
    /// и отправляет запрос с надписью из поля «Текст для превью».
    fn regenerate_preview_with_gemini(&mut self) {
        let part_index = self
            .selected_part
            .min(self.part_settings.len().saturating_sub(1));
        let Some(publication) = self
            .part_settings
            .get(part_index)
            .map(|part| &part.publication)
        else {
            return;
        };
        let Some(preview) = selected_preview_path(publication) else {
            self.set_log_message(
                "Сначала добавьте превью: без него догенерировать нечего.".to_owned(),
            );
            return;
        };
        let Some(preview_text) = gemini_preview_text(publication) else {
            self.set_log_message(
                "Сначала заполните поле «Текст для превью»: Gemini добавит его на превью."
                    .to_owned(),
            );
            return;
        };
        let Some(account) = selected_gemini_account(publication).cloned() else {
            self.set_log_message("Выберите аккаунт Gemini в карточке «Публикация».".to_owned());
            return;
        };
        let prompt = gemini_preview_prompt(&preview_text);
        let Some(item_id) = self
            .queue
            .get(self.selected_video_index())
            .map(|item| item.id)
        else {
            return;
        };
        let part_slot = self.current_part().slot;
        let output_image = new_gemini_preview_path();
        self.preview_menu_open = false;
        let script = match uploaders::prepare("gemini") {
            Ok(script) => script,
            Err(error) => {
                self.set_log_message(error);
                return;
            }
        };
        let python = uploaders::python("gemini");
        self.set_log_message(format!(
            "Открываю Gemini: отправляю превью и запрос от аккаунта {}…",
            account.name
        ));
        let tx = self.sender.clone();
        let repaint = self.egui_ctx.clone();
        thread::spawn(move || {
            let request = GeminiPreviewRequest {
                item_id,
                part_slot,
                output_image,
            };
            match run_gemini_preview_request(
                &python, &script, &account, &preview, &prompt, &request, &tx,
            ) {
                Ok(()) => log(
                    &tx,
                    format!("Gemini: окно аккаунта {} закрыто.", account.name),
                ),
                Err(error) => log(&tx, format!("Gemini [{}]: {error}", account.name)),
            }
            repaint.request_repaint();
        });
    }

    /// Если готовый файл субтитров отредактировали, перечитывает его. Возвращает
    /// `Some(новое состояние)`, если файл изменился с прошлой загрузки.
    fn reload_edited_subtitles(
        &mut self,
        item_id: u64,
        request: &SubtitleRequest,
    ) -> Option<SubtitleState> {
        let states = self.subtitle_states.get_mut(&item_id)?;
        let output_path = request.output_path();
        let current_stamp = subtitle_file_stamp(&output_path);
        match states.get(request)? {
            SubtitleState::Loading => None,
            SubtitleState::Ready { file_stamp, .. } | SubtitleState::Failed { file_stamp, .. } => {
                if *file_stamp == current_stamp {
                    return None;
                }
                let state = read_subtitle_file_state(&output_path, current_stamp);
                states.insert(request.clone(), state.clone());
                Some(state)
            }
        }
    }

    /// Запускает загрузку/извлечение субтитров выбранного ролика, как только
    /// выбран источник (модель или файл). Каждый источник ролика грузится один
    /// раз и кэшируется до конца сессии; при смене видео старый кэш ролика
    /// очищается. Изменения файла субтитров подхватываются автоматически.
    fn ensure_selected_subtitles(&mut self) {
        let index = self.selected_video_index();
        let Some(item) = self.queue.get(index) else {
            return;
        };
        let item_id = item.id;
        let video_path = item.path.trim().to_owned();
        let Some(request) = self.subtitle_source.request(&video_path) else {
            return;
        };
        if let Some(states) = self.subtitle_states.get_mut(&item_id) {
            states.retain(|key, _| key.input() == request.input());
        } else {
            self.subtitle_states.insert(item_id, HashMap::new());
        }

        if let Some(state) = self.reload_edited_subtitles(item_id, &request) {
            match state {
                SubtitleState::Ready { cues, .. } => {
                    self.set_log_message(format!(
                        "Субтитры перечитаны из отредактированного файла: {} реплик.",
                        cues.len()
                    ));
                }
                SubtitleState::Failed { error, .. } => {
                    self.set_log_message(format!("Не удалось перечитать субтитры: {error}"));
                }
                SubtitleState::Loading => {}
            }
            return;
        }

        let states = self.subtitle_states.entry(item_id).or_default();
        if states.contains_key(&request) {
            return;
        }
        states.insert(request.clone(), SubtitleState::Loading);
        let tx = self.sender.clone();
        let repaint = self.egui_ctx.clone();
        thread::spawn(move || {
            let result = load_subtitles(&request, &tx);
            let _ = tx.send(WorkerMessage::SubtitlesReady {
                item_id,
                request,
                result,
            });
            repaint.request_repaint();
        });
    }

    /// Текущий запрос на загрузку субтитров, если источник выбран и видео есть.
    fn current_subtitle_request(&self) -> Option<SubtitleRequest> {
        let item = self.queue.get(self.selected_video_index())?;
        self.subtitle_source.request(item.path.trim())
    }

    /// Состояние субтитров, соответствующее текущему источнику и видео.
    fn current_subtitle_state(&self) -> Option<&SubtitleState> {
        let item = self.queue.get(self.selected_video_index())?;
        let request = self.current_subtitle_request()?;
        self.subtitle_states.get(&item.id)?.get(&request)
    }

    /// Готовы ли субтитры для включения показа и цензуры.
    fn selected_subtitles_ready(&self) -> bool {
        matches!(
            self.current_subtitle_state(),
            Some(SubtitleState::Ready { .. })
        )
    }

    fn normalize_source_dependent_settings(&mut self) {
        if !self.selected_source_file_exists() {
            self.processing_expanded = false;
            for settings in &mut self.part_settings {
                settings.use_subtitles = false;
                settings.censor = false;
                settings.publication.enabled = false;
                settings.zalipalki.enabled = false;
            }
            self.zalipalka_paused = true;
            self.zalipalka_built = None;
        }
        if !self.selected_subtitles_ready() {
            // Источник субтитров общий для всех нарезок ролика.
            for settings in &mut self.part_settings {
                settings.use_subtitles = false;
                settings.censor = false;
            }
        }
    }

    fn selected_video_index(&self) -> usize {
        self.selected_video.min(self.queue.len().saturating_sub(1))
    }

    fn current_video_path_mut(&mut self) -> &mut String {
        let index = self.selected_video_index();
        &mut self.queue[index].path
    }

    /// Сохраняет текущие настройки интерфейса в выбранный ролик очереди.
    fn sync_current_video_settings(&mut self) {
        let index = self.selected_video_index();
        let settings = &mut self.queue[index].settings;
        settings.parts = self.parts;
        settings.segments_total = self.segments_total;
        settings.cuts = self.cuts.clone();
        settings.processing_expanded = self.processing_expanded;
        settings.selected_part = self.selected_part;
        settings.part_settings = self.part_settings.clone();
        settings.subtitle_source = self.subtitle_source.clone();
    }

    /// Загружает настройки ролика очереди в интерфейс.
    fn load_video_settings(&mut self, index: usize) {
        let settings = self.queue[index].settings.clone();
        self.parts = settings.parts.clamp(1, MAX_PARTS);
        self.segments_total = settings.segments_total.max(self.parts);
        self.cuts = settings.cuts;
        self.processing_expanded = settings.processing_expanded;
        self.part_settings = settings.part_settings;
        self.subtitle_source = settings.subtitle_source;
        self.sync_part_settings();
        self.selected_part = settings
            .selected_part
            .min(self.part_settings.len().saturating_sub(1));
        self.zalipalka_built = None;
        self.preview_menu_open = false;
    }

    /// Переключает выбранный ролик очереди и подгружает его настройки
    /// и предпросмотры.
    fn select_video(&mut self, index: usize) {
        if index >= self.queue.len() || index == self.selected_video {
            return;
        }
        self.sync_current_video_settings();
        self.cancel_text_generation();
        self.cancel_preview_generation();
        self.cancel_intro_detection();
        self.selected_video = index;
        self.load_video_settings(index);
        self.reload_selected_video_preview();
        self.reload_selected_banner_preview();
    }

    fn reload_selected_video_preview(&mut self) {
        let path = self.queue[self.selected_video_index()]
            .path
            .trim()
            .to_owned();
        if path.is_empty() || !Path::new(&path).is_file() {
            self.clear_video_preview();
        } else {
            self.load_video_preview(PathBuf::from(path));
        }
    }

    fn reload_selected_banner_preview(&mut self) {
        let path = self.current_part().banner_path.trim().to_owned();
        if path.is_empty() || !Path::new(&path).is_file() {
            self.clear_banner_preview();
        } else {
            self.load_banner_preview(PathBuf::from(path));
        }
    }

    fn sync_part_settings(&mut self) {
        self.parts = self.parts.clamp(1, MAX_PARTS);
        if self.part_settings.is_empty() {
            self.part_settings.push(PartSettings::default());
        }
        while self.part_settings.len() < self.parts {
            // Новая нарезка начинается с нулевых настроек, а не копирует
            // предыдущую. Общими остаются только исходное видео и источник
            // субтитров ролика (они хранятся в настройках ролика).
            let part_index = self.part_settings.len();
            let settings = new_part_settings(part_index);
            self.part_settings.push(settings);
        }
        self.selected_part = self.selected_part.min(self.parts - 1);
    }

    /// Заново делит ролик на равные отрезки по числу нарезок: нарезка с
    /// номером N получает N-й отрезок. Вызывается, когда пользователь сам
    /// добавляет или удаляет нарезку.
    fn reset_slots(&mut self) {
        for (index, settings) in self.part_settings.iter_mut().enumerate() {
            settings.slot = index;
        }
        self.segments_total = self.part_settings.len().max(1);
    }

    /// Переключает выбранную нарезку: у каждой нарезки свои медиафайлы,
    /// поэтому предпросмотр баннера подгружается заново.
    fn select_part(&mut self, index: usize) {
        let index = index.min(self.part_settings.len().saturating_sub(1));
        if index == self.selected_part {
            return;
        }
        self.cancel_text_generation();
        self.cancel_preview_generation();
        let old_banner = self.current_part().banner_path.trim().to_owned();
        self.selected_part = index;
        self.preview_menu_open = false;
        let new_banner = self.current_part().banner_path.trim().to_owned();
        if old_banner != new_banner {
            self.reload_selected_banner_preview();
        }
    }

    /// Длительность нарезки в секундах (последний отрезок забирает остаток).
    /// Вырезанные фрагменты уже не входят в длительность.
    fn part_duration_secs(&self, index: usize) -> Option<f64> {
        let total = self.video_duration_secs?;
        let slot = self
            .part_settings
            .get(index)
            .map_or(index, |part| part.slot);
        let effective = effective_duration(total, &self.cuts);
        Some(segment_range(effective, slot, self.segments_total).1)
    }

    fn current_run_index(&self) -> usize {
        let settings = &self.current_part().zalipalki;
        settings
            .selected_run
            .min(settings.runs.len().saturating_sub(1))
    }

    fn current_run(&self) -> ZalipalkaRun {
        self.current_part()
            .zalipalki
            .runs
            .get(self.current_run_index())
            .cloned()
            .unwrap_or_default()
    }

    /// Сколько повторов залипалки помещается в нарезку и как долго
    /// длится каждый повтор.
    fn run_plan(&self, part_index: usize, runs: &[ZalipalkaRun]) -> Vec<(f64, f64)> {
        let duration = self.part_duration_secs(part_index).unwrap_or(60.0);
        plan_zalipalka_runs(duration, runs)
    }

    fn needed_runs(&self, part_index: usize) -> usize {
        let runs = &self.part_settings[part_index].zalipalki.runs;
        self.run_plan(part_index, runs).len().max(1)
    }

    /// Доращивает список вкладок-повторов под длительность нарезки.
    /// Лишние вкладки не удаляем: если пользователь вернёт длину видео,
    /// его настройки останутся на месте.
    fn ensure_run_tabs(&mut self, part_index: usize) {
        let needed = self.needed_runs(part_index);
        let settings = &mut self.part_settings[part_index].zalipalki;
        while settings.runs.len() < needed {
            let index = settings.runs.len();
            let mut run = settings
                .runs
                .last()
                .cloned()
                .unwrap_or_else(|| ZalipalkaRun::new(ZalipalkaKind::Dome, part_index, index));
            run.seed = zalipalki::run_seed(run.kind, part_index, index);
            settings.runs.push(run);
        }
        settings.selected_run = settings.selected_run.min(needed.saturating_sub(1));
    }

    fn rebuild_zalipalka(&mut self) {
        let run = self.current_run();
        let run_index = self.current_run_index();
        self.zalipalka_sim =
            ZalipalkaSim::with_seed(run.kind, run.params, run.palette, None, run.seed);
        self.zalipalka_renderer = ZalipalkaRenderer::new_cropped(
            ZALIPALKA_SIM_SIZE,
            ZALIPALKA_SIM_SIZE,
            background_tint(run.kind, run.palette),
            SQUARE_VIEW_TOP,
        );
        self.zalipalka_texture = None;
        self.zalipalka_built = Some((self.selected_part, run_index, run));
    }

    fn sync_zalipalka(&mut self) {
        self.ensure_run_tabs(self.selected_part);
        let run = self.current_run();
        let run_index = self.current_run_index();
        let Some((part, built_run_index, built)) = self.zalipalka_built.clone() else {
            self.rebuild_zalipalka();
            return;
        };
        let structural_change = built.params.count != run.params.count
            || built.params.size != run.params.size
            || built.params.gap != run.params.gap
            || built.params.restart_secs != run.params.restart_secs;
        if part != self.selected_part
            || built_run_index != run_index
            || built.kind != run.kind
            || built.palette != run.palette
            || built.seed != run.seed
            || structural_change
        {
            self.rebuild_zalipalka();
        } else if built.params != run.params {
            self.zalipalka_sim.p = run.params;
            self.zalipalka_built = Some((part, run_index, run));
        }
    }

    fn update_zalipalka(&mut self, ctx: &egui::Context) {
        if !self.current_part().zalipalki.enabled {
            self.zalipalka_texture = None;
            return;
        }
        self.sync_zalipalka();
        if !self.zalipalka_paused {
            let dt = ctx.input(|input| input.stable_dt).clamp(0.001, 0.05);
            self.zalipalka_sim.step(dt);
        }
        self.zalipalka_renderer.begin(self.zalipalka_sim.p.trail);
        self.zalipalka_sim.draw(&mut self.zalipalka_renderer);
        self.zalipalka_renderer.to_rgba(&mut self.zalipalka_rgba);
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [ZALIPALKA_SIM_SIZE, ZALIPALKA_SIM_SIZE],
            &self.zalipalka_rgba,
        );
        match &mut self.zalipalka_texture {
            Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
            None => {
                self.zalipalka_texture = Some(ctx.load_texture(
                    "zalipalka-simulation",
                    image,
                    egui::TextureOptions::LINEAR,
                ));
            }
        }
    }

    fn poll_zalipalka_gifs(&mut self, ctx: &egui::Context) {
        while let Ok((index, frames)) = self.zalipalka_gif_receiver.try_recv() {
            let Some(gif) = self.zalipalka_gifs.get_mut(index) else {
                continue;
            };
            if !frames.is_empty() {
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [ZALIPALKA_GIF_SIZE as usize, ZALIPALKA_GIF_SIZE as usize],
                    &frames[0].rgba,
                );
                gif.texture = Some(ctx.load_texture(
                    format!("zalipalka-gif-{index}"),
                    image,
                    egui::TextureOptions::LINEAR,
                ));
                if gif.hover_started.is_some() {
                    gif.hover_started = Some(Instant::now());
                    gif.uploaded_frame = usize::MAX;
                }
            }
            gif.frames = Some(frames);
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
            "subtitles" => dialog
                .add_filter("Субтитры", &["srt", "ass", "ssa"])
                .pick_file(),
            _ => None,
        };
        if let Some(path) = selected {
            match kind {
                "video" => {
                    self.cancel_text_generation();
                    self.cancel_preview_generation();
                    let index = self.selected_video_index();
                    self.queue[index].path = path.to_string_lossy().into_owned();
                    self.queue[index].status = QueueStatus::Idle;
                    // Вырезанные фрагменты относились к прежнему файлу.
                    self.reset_cuts_for_new_source();
                    self.load_video_preview(path);
                }
                "banner" => {
                    self.current_part_mut().banner_path = path.to_string_lossy().into_owned();
                    self.load_banner_preview(path);
                }
                "subtitles" => {
                    let source = &mut self.subtitle_source;
                    source.mode = SubtitleSourceMode::File;
                    source.file = path.to_string_lossy().into_owned();
                }
                _ => {}
            }
        }
    }

    fn platform_accounts(&self, platform: AccountPlatform) -> Vec<PublishAccount> {
        match platform {
            AccountPlatform::TikTok => self.tiktok_accounts.clone(),
            AccountPlatform::YouTube => self.youtube_accounts.clone(),
            AccountPlatform::Gemini => self.gemini_accounts.clone(),
        }
    }

    fn set_platform_accounts(&mut self, platform: AccountPlatform, accounts: Vec<PublishAccount>) {
        match platform {
            AccountPlatform::TikTok => self.tiktok_accounts = accounts,
            AccountPlatform::YouTube => self.youtube_accounts = accounts,
            AccountPlatform::Gemini => self.gemini_accounts = accounts,
        }
    }

    /// Открывает проводник для выбора файла cookies. Площадка (TikTok,
    /// YouTube или Gemini) определяется автоматически по файлу.
    fn choose_account_cookies(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Cookies TikTok / YouTube / Gemini", &["txt", "json"])
            .pick_file()
        {
            self.add_publish_account_from_path(&path);
        }
    }

    /// Добавляет аккаунт из выбранного файла cookies в json-список его
    /// площадки: копирует cookies в папку аккаунтов и сохраняет список.
    fn add_publish_account_from_path(&mut self, source: &Path) {
        let bytes = match fs::read(source) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.set_log_message(format!("Не удалось прочитать файл cookies: {error}"));
                return;
            }
        };
        let content = String::from_utf8_lossy(&bytes);
        let Some(platform) = detect_cookies_platform(&content, Some(source)) else {
            self.set_log_message(
                "Не удалось определить площадку по файлу cookies: не найдены домены TikTok, YouTube или Gemini."
                    .to_owned(),
            );
            return;
        };
        let mut accounts = self.platform_accounts(platform);
        if let Some(existing) = accounts.iter().find(|account| {
            fs::read(&account.cookies)
                .map(|data| data == bytes)
                .unwrap_or(false)
        }) {
            self.set_log_message(format!(
                "Этот аккаунт уже добавлен: {} ({}).",
                existing.name,
                platform.label()
            ));
            return;
        }
        let directory = accounts_cookies_directory(platform);
        if let Err(error) = fs::create_dir_all(&directory) {
            self.set_log_message(format!(
                "Не удалось создать папку аккаунтов {}: {error}",
                directory.display()
            ));
            return;
        }
        let mut number = accounts.len() + 1;
        loop {
            let candidate = format!("{}-{number}", platform.key());
            if accounts.iter().all(|account| account.id != candidate)
                && !directory.join(format!("{candidate}.txt")).exists()
            {
                break;
            }
            number += 1;
        }
        let id = format!("{}-{number}", platform.key());
        let saved_cookies = directory.join(format!("{id}.txt"));
        if let Err(error) = fs::write(&saved_cookies, &bytes) {
            self.set_log_message(format!(
                "Не удалось сохранить файл cookies аккаунта: {error}"
            ));
            return;
        }
        let base_name = account_name_from_path(source);
        let mut name = base_name.clone();
        let mut suffix = 2;
        while accounts.iter().any(|account| account.name == name) {
            name = format!("{base_name} ({suffix})");
            suffix += 1;
        }
        let account = PublishAccount {
            id,
            name: name.clone(),
            cookies: saved_cookies.to_string_lossy().into_owned(),
        };
        accounts.push(account);
        if let Err(error) = save_publish_accounts(platform, &accounts) {
            let _ = fs::remove_file(&saved_cookies);
            self.set_log_message(error);
            return;
        }
        self.set_platform_accounts(platform, accounts);
        self.set_log_message(format!("Аккаунт {} добавлен: {name}.", platform.label()));
    }

    /// Удаляет аккаунт из json-списка площадки, его файл cookies и выбор во
    /// всех нарезках и роликах очереди.
    fn delete_publish_account(&mut self, platform: AccountPlatform, id: &str) {
        let mut accounts = self.platform_accounts(platform);
        let Some(position) = accounts.iter().position(|account| account.id == id) else {
            return;
        };
        let removed = accounts.remove(position);
        if let Err(error) = save_publish_accounts(platform, &accounts) {
            self.set_log_message(error);
            return;
        }
        let cookies_path = PathBuf::from(&removed.cookies);
        let directory = accounts_cookies_directory(platform);
        if cookies_path.starts_with(&directory) {
            let _ = fs::remove_file(&cookies_path);
        }
        if let Some(data_dir) = account_data_directory(platform, &removed.id) {
            let _ = fs::remove_dir_all(data_dir);
        }
        self.set_platform_accounts(platform, accounts);
        let remove_from = |publication: &mut PublicationSettings| {
            publication.accounts_mut(platform).retain(|a| a.id != id);
        };
        for part in &mut self.part_settings {
            remove_from(&mut part.publication);
        }
        for item in &mut self.queue {
            for part in &mut item.settings.part_settings {
                remove_from(&mut part.publication);
            }
        }
        if self
            .account_rename
            .as_ref()
            .is_some_and(|draft| draft.platform == platform && draft.id == id)
        {
            self.account_rename = None;
        }
        self.set_log_message(format!(
            "Аккаунт {} удалён: {}.",
            platform.label(),
            removed.name
        ));
    }

    /// Переименовывает аккаунт в json-списке площадки, сохраняя его
    /// идентификатор и путь к cookies, и обновляет имя во всех выборах
    /// аккаунтов у нарезок и роликов очереди.
    fn rename_publish_account(&mut self, platform: AccountPlatform, id: &str, name: &str) {
        let mut accounts = self.platform_accounts(platform);
        let old_name = match rename_publish_account_in_list(&mut accounts, id, name) {
            Ok(Some(old_name)) => old_name,
            Ok(None) => {
                self.account_rename = None;
                return;
            }
            Err(error) => {
                self.set_log_message(error);
                return;
            }
        };
        if let Err(error) = save_publish_accounts(platform, &accounts) {
            self.set_log_message(error);
            return;
        }
        let new_name = accounts
            .iter()
            .find(|account| account.id == id)
            .map(|account| account.name.clone())
            .unwrap_or_default();
        self.set_platform_accounts(platform, accounts);
        let update_selection = |publication: &mut PublicationSettings| {
            for account in publication
                .accounts_mut(platform)
                .iter_mut()
                .filter(|account| account.id == id)
            {
                account.name = new_name.clone();
            }
        };
        for part in &mut self.part_settings {
            update_selection(&mut part.publication);
        }
        for item in &mut self.queue {
            for part in &mut item.settings.part_settings {
                update_selection(&mut part.publication);
            }
        }
        self.account_rename = None;
        self.set_log_message(format!(
            "Аккаунт {} переименован: {} → {}.",
            platform.label(),
            old_name,
            new_name
        ));
    }

    fn load_video_preview(&mut self, path: PathBuf) {
        self.stop_preview_video_stream();
        self.video_frame_texture = None;
        self.video_blur_texture = None;
        self.video_frame_time = 0.0;
        self.preview_frame_dimensions = None;
        self.preview_time_secs = 0.0;
        self.preview_playhead
            .store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.preview_playing = true;
        self.preview_last_tick = Instant::now();
        self.pending_cut_start = None;
        self.restore_mode = false;
        self.timeline_dragging = false;
        self.video_duration_secs = None;
        for settings in &mut self.part_settings {
            settings.zalipalki.selected_run = 0;
        }
        self.preview_generation = self.preview_generation.wrapping_add(1);
        self.preview_texture = None;
        self.preview_blur_texture = None;
        self.begin_preview_loading();
        let generation = self.preview_generation;
        let tx = self.sender.clone();
        let repaint = self.egui_ctx.clone();
        thread::spawn(move || {
            let result = extract_preview_frame(&path);
            let _ = tx.send(WorkerMessage::PreviewReady(generation, result));
            repaint.request_repaint();
        });
    }

    fn choose_folder(&mut self) {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            self.current_part_mut().output_folder = path.to_string_lossy().into_owned();
        }
    }

    fn clear_video_preview(&mut self) {
        self.stop_preview_video_stream();
        self.video_frame_texture = None;
        self.video_blur_texture = None;
        self.video_frame_time = 0.0;
        self.preview_frame_dimensions = None;
        self.preview_time_secs = 0.0;
        self.preview_playhead
            .store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.preview_playing = true;
        self.preview_last_tick = Instant::now();
        self.pending_cut_start = None;
        self.restore_mode = false;
        self.timeline_dragging = false;
        self.preview_generation = self.preview_generation.wrapping_add(1);
        self.preview_texture = None;
        self.preview_blur_texture = None;
        self.preview_loading = false;
        self.preview_deadline = None;
        self.video_duration_secs = None;
        for settings in &mut self.part_settings {
            settings.zalipalki.selected_run = 0;
        }
    }

    /// Останавливает фоновый декодер кадров предпросмотра и звук.
    fn stop_preview_video_stream(&mut self) {
        self.preview_stream_epoch.fetch_add(1, Ordering::Relaxed);
        // Кадры старого потока не должны приниматься как кадры нового.
        self.preview_stream_generation = self.preview_stream_generation.wrapping_add(1);
        if let Some(mut child) = self.preview_decoder_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.stop_preview_audio();
        self.pending_seek_target = None;
    }

    /// Останавливает процесс звука предпросмотра.
    fn stop_preview_audio(&mut self) {
        if let Some(mut process) = self.preview_audio_child.take() {
            let _ = process.child.kill();
            let _ = process.child.wait();
            if let Some(reader) = process.stderr_reader.take() {
                let _ = reader.join();
            }
        }
        self.preview_audio_speed = 0.0;
    }

    /// Проверяет завершившийся процесс ffplay: если он упал или вывел ошибку,
    /// записывает причину в журнал, чтобы потеря звука не оставалась незамеченной.
    fn poll_preview_audio(&mut self) {
        let Some(process) = self.preview_audio_child.as_mut() else {
            return;
        };
        match process.child.try_wait() {
            Ok(Some(status)) => {
                let Some(mut process) = self.preview_audio_child.take() else {
                    return;
                };
                self.preview_audio_speed = 0.0;
                let stderr_text = process
                    .stderr_reader
                    .take()
                    .and_then(|reader| reader.join().ok())
                    .unwrap_or_default();
                if let Some(message) =
                    format_preview_audio_exit_error(status.success(), &stderr_text)
                {
                    self.set_log_message(message);
                }
            }
            Ok(None) => {}
            Err(error) => {
                self.stop_preview_audio();
                self.set_log_message(format!(
                    "Ошибка контроля звука предпросмотра (ffplay): {error}"
                ));
            }
        }
    }

    /// Запускает звук предпросмотра с позиции `start` (секунды исходника)
    /// отдельным процессом ffplay синхронно с потоком кадров. Если звук выключен,
    /// предпросмотр на паузе или идёт перетаскивание шкалы, звук не играет.
    fn restart_preview_audio(&mut self, start: f64) {
        self.stop_preview_audio();
        if !self.preview_sound_on || !self.preview_playing || self.timeline_dragging {
            return;
        }
        let Some(path) = self.selected_video_file().filter(|path| path.is_file()) else {
            return;
        };
        let Some(total) = self.video_duration_secs.filter(|total| *total > 0.0) else {
            return;
        };
        let start = start.clamp(0.0, total);
        if start >= total - 0.02 {
            return;
        }
        if !ffplay_available() {
            if !self.ffplay_missing_reported {
                self.ffplay_missing_reported = true;
                self.set_log_message(
                    "Не найден ffplay (поставляется вместе с FFmpeg): звук предпросмотра недоступен.",
                );
            }
            return;
        }
        let speed = self.current_part().speed.clamp(1.0, 5.0) as f64;
        let mut command = hidden_command("ffplay");
        command
            .args(preview_audio_args(&path, start, speed))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        match command.spawn() {
            Ok(mut child) => {
                let stderr_reader = child.stderr.take().map(spawn_preview_audio_stderr_reader);
                self.preview_audio_child = Some(PreviewAudioProcess {
                    child,
                    stderr_reader,
                });
                self.preview_audio_speed = speed as f32;
            }
            Err(error) => {
                self.set_log_message(format!(
                    "Не удалось запустить звук предпросмотра (ffplay): {error}"
                ));
            }
        }
    }

    fn selected_video_file(&self) -> Option<PathBuf> {
        let path = self.queue.get(self.selected_video_index())?.path.trim();
        (!path.is_empty()).then(|| PathBuf::from(path))
    }

    /// Запускает поток кадров исходного видео с указанного времени (секунды
    /// исходника). Декодер сам подстраивается под текущее положение шкалы.
    fn start_preview_video_stream(&mut self, start: f64) {
        if let Some(mut child) = self.preview_decoder_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.stop_preview_audio();
        self.pending_seek_target = None;
        let Some((width, height)) = self.preview_frame_dimensions else {
            return;
        };
        let Some(path) = self.selected_video_file().filter(|path| path.is_file()) else {
            return;
        };
        let Some(total) = self.video_duration_secs else {
            return;
        };
        let start = start.clamp(0.0, total);
        let generation = self
            .preview_stream_epoch
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        self.preview_stream_generation = generation;
        self.preview_last_stream_started_at = Instant::now();
        self.preview_playhead
            .store(start.to_bits(), Ordering::Relaxed);
        let filter = format!("fps={PREVIEW_VIDEO_FPS},scale={width}:{height},setsar=1,format=rgba");
        let mut command = hidden_command("ffmpeg");
        command
            .args(["-v", "error", "-ss", &format!("{start:.3}"), "-i"])
            .arg(&path)
            .args(["-an", "-sn", "-dn", "-vf", &filter])
            .args(["-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(_) => return,
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return;
        };
        self.preview_decoder_child = Some(child);
        let tx = self.sender.clone();
        let repaint = self.egui_ctx.clone();
        let epoch = Arc::clone(&self.preview_stream_epoch);
        let playhead = Arc::clone(&self.preview_playhead);
        let frame_bytes = width.saturating_mul(height).saturating_mul(4);
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut index: u64 = 0;
            loop {
                if epoch.load(Ordering::Relaxed) != generation {
                    return;
                }
                if frame_bytes == 0 {
                    return;
                }
                let mut buffer = vec![0u8; frame_bytes];
                if reader.read_exact(&mut buffer).is_err() {
                    break;
                }
                let frame_time = start + index as f64 / PREVIEW_VIDEO_FPS;
                index += 1;
                // Ждём, пока положение шкалы дойдёт до кадра; слишком старые
                // кадры пропускаем, чтобы не отставать от воспроизведения.
                let mut skip = false;
                loop {
                    if epoch.load(Ordering::Relaxed) != generation {
                        return;
                    }
                    let current = f64::from_bits(playhead.load(Ordering::Relaxed));
                    if frame_time + 0.35 < current {
                        skip = true;
                        break;
                    }
                    if frame_time <= current + 0.05 {
                        break;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                if skip {
                    continue;
                }
                if tx
                    .send(WorkerMessage::VideoFrame {
                        generation,
                        time_secs: frame_time,
                        width,
                        height,
                        rgba: buffer,
                    })
                    .is_err()
                {
                    return;
                }
                repaint.request_repaint();
            }
            if epoch.load(Ordering::Relaxed) == generation {
                let _ = tx.send(WorkerMessage::VideoStreamEnded { generation });
                repaint.request_repaint();
            }
        });
        self.restart_preview_audio(start);
    }

    /// Ставит предпросмотр на указанное время исходника и при необходимости
    /// перезапускает декодер (с небольшим ограничением частоты при перетаскивании).
    fn set_preview_time(&mut self, time: f64, immediate: bool) {
        let Some(total) = self.video_duration_secs.filter(|total| *total > 0.0) else {
            return;
        };
        let time = time.clamp(0.0, total);
        self.preview_time_secs = time;
        self.preview_playhead
            .store(time.to_bits(), Ordering::Relaxed);
        let now = Instant::now();
        let elapsed = now.duration_since(self.preview_last_stream_started_at);
        if immediate || elapsed >= Duration::from_millis(140) {
            self.pending_seek_target = None;
            self.start_preview_video_stream(time);
        } else {
            self.pending_seek_target = Some(time);
            self.egui_ctx
                .request_repaint_after(Duration::from_millis(140).saturating_sub(elapsed));
        }
    }

    /// Продвигает предпросмотр во времени с учётом скорости и пропускает
    /// вырезанные фрагменты.
    fn advance_preview_playback(&mut self, ctx: &egui::Context) {
        self.poll_preview_audio();
        let now = Instant::now();
        let dt = now
            .duration_since(self.preview_last_tick)
            .as_secs_f64()
            .clamp(0.0, 0.25);
        self.preview_last_tick = now;
        if let Some(target) = self.pending_seek_target {
            let target = if self.preview_playing && !self.timeline_dragging {
                self.preview_time_secs
            } else {
                target
            };
            let elapsed = now.duration_since(self.preview_last_stream_started_at);
            if elapsed >= Duration::from_millis(140) {
                self.start_preview_video_stream(target);
            } else {
                self.pending_seek_target = Some(target);
                ctx.request_repaint_after(Duration::from_millis(140).saturating_sub(elapsed));
            }
        }
        let Some(total) = self.video_duration_secs.filter(|total| *total > 0.0) else {
            return;
        };
        if !self.selected_source_file_exists() {
            return;
        }
        if self.preview_playing && !self.timeline_dragging {
            let speed_value = self.current_part().speed.clamp(1.0, 5.0);
            let speed = speed_value as f64;
            let audio_speed_changed = self.preview_audio_child.is_some()
                && (self.preview_audio_speed - speed_value).abs() > 0.001;
            let effective = effective_duration(total, &self.cuts);
            if effective > 0.05 {
                let mut time = self.preview_time_secs + dt * speed;
                let mut skipped_cut = false;
                for _ in 0..16 {
                    let before = time;
                    for cut in &self.cuts {
                        if let Some(cut) = cut.normalized(total) {
                            if time >= cut.start && time < cut.end {
                                time = cut.end;
                                skipped_cut = true;
                            }
                        }
                    }
                    if (time - before).abs() < 1e-9 {
                        break;
                    }
                }
                let mut restart_stream = None;
                if time >= total - 1e-6 {
                    time = 0.0;
                    restart_stream = Some(0.0);
                } else if skipped_cut {
                    restart_stream = Some(time);
                }
                self.preview_time_secs = time;
                self.preview_playhead
                    .store(time.to_bits(), Ordering::Relaxed);
                if let Some(start) = restart_stream {
                    self.start_preview_video_stream(start);
                } else if audio_speed_changed {
                    self.restart_preview_audio(time);
                }
            }
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }

    fn begin_preview_loading(&mut self) {
        self.preview_loading = true;
        self.preview_deadline = Some(Instant::now() + Duration::from_secs(PREVIEW_TIMEOUT_SECS));
    }

    fn check_preview_timeout(&mut self) {
        if !self.preview_loading {
            return;
        }
        let Some(deadline) = self.preview_deadline else {
            return;
        };
        if Instant::now() < deadline {
            return;
        }
        self.preview_loading = false;
        self.preview_deadline = None;
        self.preview_texture = None;
        self.preview_blur_texture = None;
        self.video_duration_secs = None;
        self.set_log_message(format!(
            "Не удалось подготовить превью за {PREVIEW_TIMEOUT_SECS} секунд — файл пропущен"
        ));
    }

    fn load_banner_preview(&mut self, path: PathBuf) {
        self.banner_preview_generation = self.banner_preview_generation.wrapping_add(1);
        self.banner_preview_texture = None;
        self.banner_preview_keyed_texture = None;
        self.banner_source_size = None;
        let generation = self.banner_preview_generation;
        let tx = self.sender.clone();
        let repaint = self.egui_ctx.clone();
        thread::spawn(move || {
            let result = extract_banner_preview_frame(&path);
            let _ = tx.send(WorkerMessage::BannerPreviewReady(generation, result));
            repaint.request_repaint();
        });
    }

    fn clear_banner_preview(&mut self) {
        self.banner_preview_generation = self.banner_preview_generation.wrapping_add(1);
        self.banner_preview_texture = None;
        self.banner_preview_keyed_texture = None;
        self.banner_source_size = None;
    }

    /// После успешной обработки (и публикации, если она включена) убирает из
    /// списка обработанную нарезку и переключает на следующую, вместе с её
    /// настройками. Если у ролика нарезок не было (или это была последняя),
    /// из очереди убирается весь ролик и выбирается следующий. Шкала
    /// обнуляется. Видеофайлы на диске не удаляются.
    fn finish_processed(&mut self, item_id: u64, slot: usize) {
        self.progress = 0.0;
        self.failed = false;
        self.color_picker_position = None;
        self.description_generating = None;
        self.description_request_id = self.description_request_id.wrapping_add(1);
        self.cancel_preview_generation();
        self.cancel_intro_detection();
        self.preview_menu_open = false;
        self.sync_current_video_settings();
        let selected_id = self.queue[self.selected_video_index()].id;
        match remove_processed(&mut self.queue, item_id, slot) {
            None => return,
            Some(ProcessedRemoval::Part {
                item_index,
                remaining,
            }) => {
                if self.queue[item_index].id == selected_id {
                    self.load_video_settings(item_index);
                    self.reload_selected_banner_preview();
                }
                self.set_log_message(format!(
                    "Нарезка {} обработана и убрана из списка, осталось нарезок: {remaining}.",
                    slot + 1
                ));
            }
            Some(ProcessedRemoval::Item {
                item_index,
                removed_id,
            }) => {
                remove_item_subtitles(&mut self.subtitle_states, removed_id);
                if removed_id == selected_id {
                    self.selected_video = item_index.min(self.queue.len() - 1);
                    self.load_video_settings(self.selected_video);
                    self.reload_selected_video_preview();
                    self.reload_selected_banner_preview();
                } else {
                    self.selected_video = self
                        .queue
                        .iter()
                        .position(|item| item.id == selected_id)
                        .unwrap_or(0);
                }
                let left = self
                    .queue
                    .iter()
                    .filter(|item| !item.path.is_empty())
                    .count();
                self.set_log_message(format!(
                    "Ролик обработан и убран из очереди, осталось роликов: {left}."
                ));
            }
        }
        self.zalipalka_paused = true;
        self.zalipalka_built = None;
    }

    fn part_subtitle_text(&self, part_index: usize, cues: &[SubtitleCue]) -> String {
        let count = self.segments_total.max(1);
        let slot = self
            .part_settings
            .get(part_index)
            .map_or(part_index, |part| part.slot);
        let selected_cues = if count > 1 {
            if let Some(total_duration) = self.video_duration_secs {
                // Сначала переносим субтитры на шкалу без вырезанных
                // фрагментов, затем берём реплики нужной нарезки.
                let mapped = map_cues_through_cuts(cues, &self.cuts, total_duration);
                let effective = effective_duration(total_duration, &self.cuts);
                let (start, part_duration) = segment_range(effective, slot, count);
                let clipped = clip_cues(&mapped, start, part_duration);
                if clipped.is_empty() {
                    mapped
                } else {
                    clipped
                }
            } else {
                cues.to_vec()
            }
        } else if let Some(total_duration) = self.video_duration_secs {
            map_cues_through_cuts(cues, &self.cuts, total_duration)
        } else {
            cues.to_vec()
        };
        selected_cues
            .iter()
            .flat_map(|cue| cue.text.split_whitespace())
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn start_description_generation(&mut self, platform: UploadPlatform) {
        self.start_text_generation(GeneratedTextTarget::Platform(platform));
    }

    fn start_preview_text_generation(&mut self) {
        self.start_text_generation(GeneratedTextTarget::PreviewText);
    }

    /// Генерирует текст в отдельном поле: описание площадки (с хештегами)
    /// или «Текст для превью» (без хештегов, своим скриптом). Результат
    /// записывается либо в описание выбранной площадки, либо в «Текст для
    /// превью».
    fn start_text_generation(&mut self, target: GeneratedTextTarget) {
        if self.description_generating.is_some() {
            return;
        }
        let item_index = self.selected_video_index();
        let Some(item_id) = self.queue.get(item_index).map(|item| item.id) else {
            return;
        };
        let part_index = self
            .selected_part
            .min(self.part_settings.len().saturating_sub(1));
        let part_slot = self
            .part_settings
            .get(part_index)
            .map(|settings| settings.slot)
            .unwrap_or(part_index);
        let keywords = self
            .part_settings
            .get(part_index)
            .map(|settings| match target {
                GeneratedTextTarget::Platform(UploadPlatform::TikTok) => {
                    settings.publication.tiktok.keywords.trim().to_owned()
                }
                GeneratedTextTarget::Platform(UploadPlatform::YouTube) => {
                    settings.publication.youtube.keywords.trim().to_owned()
                }
                GeneratedTextTarget::PreviewText => {
                    preview_text_keywords(&settings.publication).unwrap_or_default()
                }
            })
            .unwrap_or_default();
        if keywords.is_empty() && matches!(target, GeneratedTextTarget::Platform(_)) {
            self.set_log_message("Введите ключевые слова для генерации описания.");
            return;
        }
        let cues = match self.current_subtitle_state() {
            Some(SubtitleState::Ready { cues, .. }) => cues.clone(),
            Some(SubtitleState::Loading) => {
                self.set_log_message("Дождитесь окончания загрузки субтитров.");
                return;
            }
            _ => {
                self.set_log_message("Сначала загрузите субтитры в карточке «Медиафайлы».");
                return;
            }
        };
        let subtitles = self.part_subtitle_text(part_index, &cues);
        if subtitles.trim().is_empty() {
            self.set_log_message("В субтитрах нет текста для генерации.");
            return;
        }

        self.description_request_id = self.description_request_id.wrapping_add(1);
        let request_id = self.description_request_id;
        self.description_generating = Some(target);
        match target {
            GeneratedTextTarget::Platform(platform) => self.set_log_message(format!(
                "Генерирую описание для {} через Qwen3.5-9B…",
                platform.label()
            )),
            GeneratedTextTarget::PreviewText => {
                self.set_log_message("Генерирую текст для превью через Qwen3.5-9B…".to_owned())
            }
        }
        let tx = self.sender.clone();
        let repaint = self.egui_ctx.clone();
        thread::spawn(move || {
            let result = run_qwen_generated_text(target, &subtitles, &keywords);
            let _ = tx.send(WorkerMessage::DescriptionReady {
                request_id,
                item_id,
                part_slot,
                target,
                result,
            });
            repaint.request_repaint();
        });
    }

    fn start(&mut self) {
        if self.running {
            return;
        }
        self.sync_current_video_settings();
        if !tool_exists("ffmpeg") || !tool_exists("ffprobe") {
            self.set_log_message("Не найдены FFmpeg/FFprobe в PATH");
            return;
        }
        if matches!(self.current_subtitle_state(), Some(SubtitleState::Loading)) {
            self.set_log_message("Субтитры ещё загружаются — дождитесь окончания");
            return;
        }
        if self.intro_generating {
            self.set_log_message("Qwen ещё ищет заставку и рекламу — дождитесь окончания");
            return;
        }

        // Обрабатываем только выбранный ролик и выбранную нарезку. Чтобы
        // обработать другую нарезку или другой ролик, переключитесь на них.
        let index = self.selected_video_index();
        let settings = self.queue[index].settings.clone();
        if !Path::new(self.queue[index].path.trim()).is_file() {
            self.queue[index].status = QueueStatus::Failed;
            self.set_log_message("Выберите существующий видеофайл");
            return;
        }
        if let Some(error) = video_publication_error(&settings) {
            self.queue[index].status = QueueStatus::Failed;
            self.set_log_message(error);
            return;
        }
        // Без папки экспорта обрабатываем только при включённой публикации:
        // результат уйдёт во временную папку проекта.
        let folder = active_part(&settings)
            .map(|part| part.output_folder.trim())
            .unwrap_or("");
        let folder_ready = if folder.is_empty() {
            video_publishes(&settings)
        } else {
            Path::new(folder).is_dir()
        };
        if !folder_ready {
            self.queue[index].status = QueueStatus::Failed;
            self.set_log_message("Выберите существующую папку сохранения");
            return;
        }
        let ready_cues = match self.current_subtitle_state() {
            Some(SubtitleState::Ready { cues, .. }) => Some(cues.clone()),
            _ => None,
        };
        let needs_subtitle_data = active_part(&settings)
            .map(|part| part.use_subtitles || part.censor)
            .unwrap_or(false);
        if needs_subtitle_data && ready_cues.is_none() {
            self.queue[index].status = QueueStatus::Failed;
            let message = match self.current_subtitle_state() {
                Some(SubtitleState::Failed { error, .. }) => {
                    format!("Субтитры не загружены: {error}")
                }
                Some(SubtitleState::Loading) => {
                    "Субтитры ещё загружаются — попробуйте запустить чуть позже".to_owned()
                }
                _ => "Субтитры ещё не загружены".to_owned(),
            };
            self.set_log_message(message);
            return;
        }
        let config = queue_job(&self.queue[index], ready_cues.as_deref().unwrap_or(&[]));
        self.queue[index].status = QueueStatus::Idle;

        self.running = true;
        self.running_item = None;
        self.running_target = active_part(&settings).map(|part| (self.queue[index].id, part.slot));
        self.failed = false;
        self.progress = 0.0;
        self.set_log_message("Начинаю обработку выбранной нарезки.".to_owned());
        let tx = self.sender.clone();
        let repaint = self.egui_ctx.clone();
        thread::spawn(move || {
            let _ = tx.send(WorkerMessage::ItemStarted(index));
            log(&tx, format!("Запуск: {}", config.input.display()));
            let result = process_video(config, &tx);
            let failed = usize::from(result.is_err());
            let _ = tx.send(WorkerMessage::ItemFinished(index, result));
            let _ = tx.send(WorkerMessage::QueueFinished { total: 1, failed });
            repaint.request_repaint();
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
                WorkerMessage::ItemStarted(index) => {
                    self.running_item = Some(index);
                    self.progress = 0.0;
                    if let Some(item) = self.queue.get_mut(index) {
                        item.status = QueueStatus::Running;
                    }
                }
                WorkerMessage::ItemFinished(index, result) => {
                    let status = if result.is_ok() {
                        QueueStatus::Done
                    } else {
                        QueueStatus::Failed
                    };
                    if let Some(item) = self.queue.get_mut(index) {
                        item.status = status;
                    }
                    match result {
                        Ok(path) => self.set_log_message(format!(
                            "Ролик {} готов: {}",
                            index + 1,
                            path.display()
                        )),
                        Err(error) => {
                            self.set_log_message(format!("Ролик {}: ошибка: {error}", index + 1))
                        }
                    }
                }
                WorkerMessage::QueueFinished { total, failed } => {
                    self.running = false;
                    self.running_item = None;
                    self.failed = failed > 0;
                    let target = self.running_target.take();
                    if failed == 0 {
                        if let Some((item_id, slot)) = target {
                            self.finish_processed(item_id, slot);
                        } else {
                            self.progress = 0.0;
                        }
                        if total > 1 {
                            self.set_log_message(format!(
                                "Очередь завершена: обработано роликов — {total}."
                            ));
                        }
                    } else if total > 1 {
                        self.set_log_message(format!(
                            "Очередь завершена: успешно {} из {total}.",
                            total - failed
                        ));
                    }
                }
                WorkerMessage::SubtitlesReady {
                    item_id,
                    request,
                    result,
                } => {
                    let still_loading = matches!(
                        self.subtitle_states
                            .get(&item_id)
                            .and_then(|states| states.get(&request)),
                        Some(SubtitleState::Loading)
                    );
                    if !still_loading {
                        continue;
                    }
                    match result {
                        Ok(cues) => {
                            let count = cues.len();
                            let file_stamp = subtitle_file_stamp(&request.output_path());
                            self.subtitle_states
                                .entry(item_id)
                                .or_default()
                                .insert(request, SubtitleState::Ready { cues, file_stamp });
                            self.set_log_message(format!("Субтитры загружены рядом с оригинальным видео (можно самостоятельно подправить): {count} реплик."));
                        }
                        Err(error) => {
                            let file_stamp = subtitle_file_stamp(&request.output_path());
                            self.set_log_message(format!("Не удалось загрузить субтитры: {error}"));
                            self.subtitle_states
                                .entry(item_id)
                                .or_default()
                                .insert(request, SubtitleState::Failed { error, file_stamp });
                        }
                    }
                }
                WorkerMessage::DescriptionReady {
                    request_id,
                    item_id,
                    part_slot,
                    target,
                    result,
                } => {
                    if request_id != self.description_request_id {
                        continue;
                    }
                    self.description_generating = None;
                    match result {
                        Ok(generated) => {
                            let char_count = generated.chars().count();
                            let selected_id = self
                                .queue
                                .get(self.selected_video_index())
                                .map(|item| item.id);
                            let applied = store_generated_text(
                                &mut self.queue,
                                selected_id,
                                &mut self.part_settings,
                                item_id,
                                part_slot,
                                target,
                                &generated,
                            );
                            if applied {
                                match target {
                                    GeneratedTextTarget::Platform(platform) => {
                                        self.set_log_message(format!(
                                            "Описание для {} сгенерировано ({char_count} симв.).",
                                            platform.label()
                                        ));
                                    }
                                    GeneratedTextTarget::PreviewText => {
                                        self.set_log_message(format!(
                                            "Текст для превью сгенерирован ({char_count} симв.)."
                                        ));
                                    }
                                }
                            }
                        }
                        Err(error) => {
                            let subject = match target {
                                GeneratedTextTarget::Platform(_) => "описание",
                                GeneratedTextTarget::PreviewText => "текст для превью",
                            };
                            self.set_log_message(format!(
                                "Не удалось сгенерировать {subject}: {error}"
                            ));
                        }
                    }
                }
                WorkerMessage::GeminiPreviewReady {
                    item_id,
                    part_slot,
                    path,
                } => {
                    let preview_path = path.to_string_lossy().into_owned();
                    let selected_id = self
                        .queue
                        .get(self.selected_video_index())
                        .map(|item| item.id);
                    let applied = store_generated_preview(
                        &mut self.queue,
                        selected_id,
                        &mut self.part_settings,
                        item_id,
                        part_slot,
                        &preview_path,
                    );
                    if applied {
                        self.set_log_message(format!(
                            "Превью заменено картинкой Gemini: {}",
                            path.display()
                        ));
                    } else {
                        remove_generated_preview(&preview_path);
                    }
                }
                WorkerMessage::PreviewImageReady {
                    request_id,
                    item_id,
                    part_slot,
                    result,
                } => {
                    if request_id != self.preview_request_id {
                        if let Ok(path) = result {
                            remove_generated_preview(&path.to_string_lossy());
                        }
                        continue;
                    }
                    self.preview_generating = false;
                    match result {
                        Ok(path) => {
                            let preview_path = path.to_string_lossy().into_owned();
                            let selected_id = self
                                .queue
                                .get(self.selected_video_index())
                                .map(|item| item.id);
                            let applied = store_generated_preview(
                                &mut self.queue,
                                selected_id,
                                &mut self.part_settings,
                                item_id,
                                part_slot,
                                &preview_path,
                            );
                            if applied {
                                self.set_log_message(format!("Превью готово: {}", path.display()));
                            } else {
                                remove_generated_preview(&preview_path);
                            }
                        }
                        Err(error) => {
                            self.set_log_message(format!(
                                "Не удалось сгенерировать превью: {error}"
                            ));
                        }
                    }
                }
                WorkerMessage::IntroReady {
                    request_id,
                    item_id,
                    result,
                    warnings,
                } => {
                    if request_id != self.intro_request_id {
                        continue;
                    }
                    self.intro_generating = false;
                    let warning_note = if warnings.is_empty() {
                        String::new()
                    } else {
                        format!(" Предупреждения: {}", warnings.join(" | "))
                    };
                    match result {
                        Ok(cuts) if !cuts.is_empty() => {
                            let selected_id = self
                                .queue
                                .get(self.selected_video_index())
                                .map(|item| item.id);
                            let mut added = Vec::new();
                            let mut skipped = 0usize;
                            for cut in cuts {
                                let cut = if selected_id == Some(item_id) {
                                    self.video_duration_secs
                                        .and_then(|total| cut.normalized(total))
                                        .unwrap_or(cut)
                                } else {
                                    cut
                                };
                                if self.push_cut_to_item(item_id, cut) {
                                    added.push(cut);
                                } else {
                                    skipped += 1;
                                }
                            }
                            if selected_id == Some(item_id) && !added.is_empty() {
                                self.sync_current_video_settings();
                            }
                            if added.is_empty() {
                                self.set_log_message(format!(
                                    "Qwen нашёл заставку или рекламу, но эти участки уже вырезаны.{warning_note}"
                                ));
                            } else {
                                let ranges = added
                                    .iter()
                                    .map(|cut| {
                                        format!(
                                            "{}–{}",
                                            format_timecode(cut.start),
                                            format_timecode(cut.end)
                                        )
                                    })
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                let skipped_note = if skipped > 0 {
                                    format!(", уже вырезано: {skipped}")
                                } else {
                                    String::new()
                                };
                                self.set_log_message(format!(
                                    "Вырезано отрезков заставки и рекламы: {} ({ranges}{skipped_note}).{warning_note}",
                                    added.len()
                                ));
                            }
                        }
                        Ok(_) => {
                            self.set_log_message(format!(
                                "Qwen не нашёл заставку или рекламу в субтитрах и на кадрах.{warning_note}"
                            ));
                        }
                        Err(error) => {
                            self.set_log_message(format!(
                                "Не удалось найти заставку и рекламу по субтитрам и кадрам: {error}"
                            ));
                        }
                    }
                }
                WorkerMessage::PreviewReady(generation, result)
                    if generation == self.preview_generation =>
                {
                    self.preview_loading = false;
                    self.preview_deadline = None;
                    match result {
                        Ok(frame) => {
                            let frame_width = frame.width;
                            let frame_height = frame.height;
                            self.video_duration_secs = Some(frame.duration_secs);
                            self.preview_time_secs = 0.0;
                            self.preview_playhead
                                .store(0.0_f64.to_bits(), Ordering::Relaxed);
                            self.preview_frame_dimensions = Some((frame_width, frame_height));
                            self.preview_playing = true;
                            self.preview_last_tick = Instant::now();
                            self.video_frame_time = 0.0;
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
                            self.start_preview_video_stream(0.0);
                        }
                        Err(error) => {
                            self.preview_texture = None;
                            self.preview_blur_texture = None;
                            self.video_duration_secs = None;
                            self.set_log_message(format!("Не удалось создать превью: {error}"));
                        }
                    }
                }
                WorkerMessage::PreviewReady(_, _) => {}
                WorkerMessage::VideoFrame {
                    generation,
                    time_secs,
                    width,
                    height,
                    rgba,
                } if generation == self.preview_stream_generation => {
                    let playhead = self.preview_time_secs;
                    if time_secs <= playhead + 0.25 && time_secs + 0.5 >= playhead {
                        let image =
                            egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba);
                        if let Some(texture) = self.video_frame_texture.as_mut() {
                            if texture.size() == [width, height] {
                                texture.set(image, egui::TextureOptions::LINEAR);
                            } else {
                                self.video_frame_texture = Some(ctx.load_texture(
                                    "video-frame",
                                    image,
                                    egui::TextureOptions::LINEAR,
                                ));
                            }
                        } else {
                            self.video_frame_texture = Some(ctx.load_texture(
                                "video-frame",
                                image,
                                egui::TextureOptions::LINEAR,
                            ));
                        }
                        if width > height {
                            let blur = blurred_video_cover_image(&rgba, width, height);
                            if let Some(texture) = self.video_blur_texture.as_mut() {
                                if texture.size() == [VIDEO_BLUR_WIDTH, VIDEO_BLUR_HEIGHT] {
                                    texture.set(blur, egui::TextureOptions::LINEAR);
                                } else {
                                    self.video_blur_texture = Some(ctx.load_texture(
                                        "video-frame-blur",
                                        blur,
                                        egui::TextureOptions::LINEAR,
                                    ));
                                }
                            } else {
                                self.video_blur_texture = Some(ctx.load_texture(
                                    "video-frame-blur",
                                    blur,
                                    egui::TextureOptions::LINEAR,
                                ));
                            }
                        }
                        self.video_frame_time = time_secs;
                    }
                }
                WorkerMessage::VideoFrame { .. } => {}
                WorkerMessage::VideoStreamEnded { generation }
                    if generation == self.preview_stream_generation => {}
                WorkerMessage::VideoStreamEnded { .. } => {}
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
                            let keyed = key_green_screen(&frame.rgba);
                            self.banner_preview_keyed_texture = Some(ctx.load_texture(
                                "banner-preview-keyed",
                                egui::ColorImage::from_rgba_unmultiplied(
                                    [frame.width, frame.height],
                                    &keyed,
                                ),
                                egui::TextureOptions::LINEAR,
                            ));
                        }
                        Err(error) => {
                            self.set_log_message(format!(
                                "Не удалось создать превью баннера: {error}"
                            ));
                        }
                    }
                }
                WorkerMessage::BannerPreviewReady(_, _) => {}
            }
        }
    }

    fn draw_main(
        &mut self,
        ui: &mut egui::Ui,
        viewport_size: Vec2,
        viewport_offset: Vec2,
        viewport_origin: egui::Pos2,
    ) {
        self.ensure_selected_subtitles();
        self.normalize_source_dependent_settings();
        let viewport_delta = viewport_origin
            - self.last_viewport_origin
            - (viewport_offset - self.last_viewport_offset);
        if let Some(position) = &mut self.color_picker_position {
            position.x += viewport_delta.x;
            position.y += viewport_delta.y;
        }
        self.last_viewport_offset = viewport_offset;
        self.last_viewport_origin = viewport_origin;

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

        let available = viewport_size.x;
        let left_width = (available * 0.44).clamp(360.0, 620.0);
        let middle_width = (available * 0.22).clamp(280.0, 380.0);
        let gaps = 24.0;
        let right_width = (available - left_width - middle_width - gaps).clamp(280.0, 460.0);
        let content_width = left_width + middle_width + right_width + gaps;
        let horizontal_offset = ((available - content_width) * 0.5).max(0.0);
        let mut color_picker_position = None;
        let zalipalka_sim_visible = self.current_part().zalipalki.enabled;
        ui.horizontal_top(|ui| {
            ui.add_space(horizontal_offset);
            ui.allocate_ui_with_layout(
                Vec2::new(left_width, viewport_size.y),
                Layout::top_down(Align::Min),
                |ui| {
                    card(ui, |ui| self.draw_media_card(ui));
                    ui.add_space(10.0);
                    card(ui, |ui| self.draw_settings_card(ui));
                    ui.add_space(10.0);
                    card(ui, |ui| self.draw_zalipalki_card(ui));
                },
            );
            ui.add_space(12.0);
            ui.allocate_ui_with_layout(
                Vec2::new(middle_width, viewport_size.y),
                Layout::top_down(Align::Min),
                |ui| {
                    let color_picker_open = ui.ctx().memory(|memory| memory.any_popup_open());
                    card(ui, |ui| self.draw_preview_card(ui));
                    ui.add_space(10.0);
                    card(ui, |ui| self.draw_queue_card(ui));
                    ui.add_space(10.0);
                    let log_rect = card(ui, |ui| self.draw_log_card(ui));
                    let mut sim_bottom = None;
                    if zalipalka_sim_visible {
                        ui.add_space(10.0);
                        sim_bottom = Some(card(ui, |ui| self.draw_zalipalka_sim_card(ui)).bottom());
                    }
                    let picker_y = sim_bottom.unwrap_or(log_rect.bottom()) + COLOR_PICKER_GAP;
                    color_picker_position = Some(egui::pos2(log_rect.left(), picker_y));
                    if color_picker_open {
                        ui.add_space(COLOR_PICKER_GAP + COLOR_PICKER_HEIGHT);
                    }
                },
            );
            ui.add_space(12.0);
            ui.allocate_ui_with_layout(
                Vec2::new(right_width, viewport_size.y),
                Layout::top_down(Align::Min),
                |ui| {
                    card(ui, |ui| self.draw_publication_card(ui));
                },
            );
        });
        self.color_picker_position = color_picker_position;
        // Плавающая карточка шкалы прижата к низу окна и перекрывает страницу:
        // удлиняем страницу на её высоту, чтобы последние карточки можно было
        // пролистать выше неё.
        ui.add_space(self.timeline_card_height + TIMELINE_BOTTOM_MARGIN + 16.0);
    }

    /// Карточка «Шкала видео»: прижата к низу окна по центру, занимает 70%
    /// ширины окна, остаётся на месте при прокрутке страницы и лежит поверх
    /// всех карточек.
    fn draw_timeline_overlay(&mut self, ctx: &egui::Context) {
        let screen = ctx.screen_rect();
        let width = (screen.width() * TIMELINE_WIDTH_FRACTION)
            .max(320.0)
            .min((screen.width() - 16.0).max(1.0));
        let mut card_rect = None;
        egui::Area::new(egui::Id::new("timeline-overlay"))
            // Tooltip-слой выше всплывающих окон (например, выбора цвета):
            // шкала всегда поверх всего остального.
            .order(egui::Order::Tooltip)
            .anchor(
                egui::Align2::CENTER_BOTTOM,
                Vec2::new(0.0, -TIMELINE_BOTTOM_MARGIN),
            )
            .show(ctx, |ui| {
                ui.set_width(width);
                card_rect = Some(
                    egui::Frame::none()
                        .fill(PANEL)
                        .rounding(egui::Rounding::same(12.0))
                        .inner_margin(egui::Margin::same(10.0))
                        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(55, 63, 78)))
                        .shadow(egui::epaint::Shadow {
                            offset: Vec2::new(0.0, 4.0),
                            blur: 18.0,
                            spread: 0.0,
                            color: Color32::from_black_alpha(140),
                        })
                        .show(ui, |ui| {
                            ui.set_width((width - 22.0).max(0.0));
                            self.draw_timeline_card(ui);
                        })
                        .response
                        .rect,
                );
            });
        if let Some(rect) = card_rect {
            self.timeline_card_height = rect.height();
        }
    }

    /// Меняет масштаб шкалы так, чтобы точка под `anchor_x` (отступ от левого
    /// края видимой части) осталась на месте.
    fn set_timeline_zoom(
        &mut self,
        new_zoom: f32,
        max_zoom: f32,
        viewport_width: f32,
        anchor_x: f32,
    ) {
        let new_zoom = new_zoom.clamp(1.0, max_zoom.max(1.0));
        self.timeline_scroll_x = timeline_zoom_scroll(
            self.timeline_zoom,
            new_zoom,
            self.timeline_scroll_x,
            viewport_width,
            anchor_x,
        );
        self.timeline_zoom = new_zoom;
    }

    fn draw_media_card(&mut self, ui: &mut egui::Ui) {
        section_title(
            ui,
            "",
            "Медиафайлы",
            "Исходник, субтитры, нарезки, папка экспорта и баннер",
        );
        ui.add_space(10.0);
        let (choose_video, video_path_changed) = path_input(
            ui,
            "Исходное видео",
            self.current_video_path_mut(),
            "Выбрать видео…",
            "Обзор",
            true,
        );
        if video_path_changed {
            self.cancel_text_generation();
            self.cancel_preview_generation();
            // Вырезанные фрагменты относятся к прежнему файлу.
            self.reset_cuts_for_new_source();
            let index = self.selected_video_index();
            self.queue[index].status = QueueStatus::Idle;
            let item_id = self.queue[index].id;
            self.subtitle_states.remove(&item_id);
            if self.queue[index].path.trim().is_empty() {
                self.clear_video_preview();
            } else if Path::new(self.queue[index].path.trim()).is_file() {
                let path = PathBuf::from(self.queue[index].path.trim());
                self.load_video_preview(path);
            } else {
                self.clear_video_preview();
            }
        }
        if choose_video {
            self.choose_file("video");
        }
        ui.add_space(12.0);
        let source_available = self.source_video_selected();
        let mut choose_subtitles = false;
        let source = &mut self.subtitle_source;
        ui.add_enabled_ui(source_available, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Субтитры").size(11.0).color(MUTED));
                selectable_chip(
                    ui,
                    &mut source.mode,
                    SubtitleSourceMode::Whisper,
                    "Модель Whisper",
                );
                selectable_chip(
                    ui,
                    &mut source.mode,
                    SubtitleSourceMode::GigaAm,
                    "GigaAM v2",
                );
                selectable_chip(
                    ui,
                    &mut source.mode,
                    SubtitleSourceMode::File,
                    "Загрузить файл",
                );
            });
            match source.mode {
                SubtitleSourceMode::Whisper => {
                    if !source.model.is_empty() && !WHISPER_MODELS.contains(&source.model.as_str())
                    {
                        source.model.clear();
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Модель").size(11.0).color(MUTED));
                        whisper_model_combo(ui, &mut source.model);
                    });
                }
                SubtitleSourceMode::GigaAm => {
                    if !source.gigaam_model.is_empty()
                        && !GIGAAM_MODELS.contains(&source.gigaam_model.as_str())
                    {
                        source.gigaam_model.clear();
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Модель").size(11.0).color(MUTED));
                        gigaam_model_combo(ui, &mut source.gigaam_model);
                    });
                }
                SubtitleSourceMode::File => {
                    let (choose, _) = path_input(
                        ui,
                        "Файл",
                        &mut source.file,
                        "Путь к .srt, .ass или .ssa…",
                        "Загрузить…",
                        true,
                    );
                    choose_subtitles = choose;
                }
            }
        });
        if choose_subtitles {
            self.choose_file("subtitles");
        }
        ui.add_space(4.0);
        self.draw_part_selector(ui);
        ui.add_space(8.0);
        if path_input(
            ui,
            "Папка экспорта",
            &mut self.current_part_mut().output_folder,
            "Выбрать папку…",
            "Обзор",
            source_available,
        )
        .0
        {
            self.choose_folder();
        }
        ui.add_space(12.0);
        let (choose_banner, banner_path_changed) = path_input(
            ui,
            "Баннер",
            &mut self.current_part_mut().banner_path,
            "Добавить баннер…",
            "Обзор",
            source_available,
        );
        if choose_banner {
            self.choose_file("banner");
        } else if banner_path_changed {
            let path = self.current_part().banner_path.trim().to_owned();
            if path.is_empty() {
                self.clear_banner_preview();
            } else if Path::new(&path).is_file() {
                self.load_banner_preview(PathBuf::from(path));
            } else {
                self.clear_banner_preview();
            }
        }
    }

    fn draw_publication_card(&mut self, ui: &mut egui::Ui) {
        let source_available = self.selected_source_file_exists();
        let subtitles_ready = self.selected_subtitles_ready();
        let description_generating = self.description_generating;
        let preview_generating = self.preview_generating;
        let preview_menu_open = self.preview_menu_open;
        let mut preview_action: Option<PreviewUiAction> = None;
        let part_index = self
            .selected_part
            .min(self.part_settings.len().saturating_sub(1));
        let enabled_before = self.current_part().publication.enabled;
        let mut enabled = enabled_before;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Публикация").size(14.0).strong().color(TEXT));
                ui.label(
                    RichText::new("Опубликовать в TikTok и YouTube Shorts")
                        .size(10.0)
                        .color(MUTED),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled(
                    source_available,
                    egui::Checkbox::new(&mut enabled, RichText::new("Добавить").color(TEXT)),
                );
            });
        });
        if enabled != enabled_before {
            if let Some(settings) = self.part_settings.get_mut(part_index) {
                settings.publication.enabled = enabled;
            }
        }
        if !enabled {
            return;
        }
        let part_index = self
            .selected_part
            .min(self.part_settings.len().saturating_sub(1));
        let tiktok_accounts = self.tiktok_accounts.clone();
        let youtube_accounts = self.youtube_accounts.clone();
        let gemini_accounts = self.gemini_accounts.clone();
        let mut account_picker = self.account_picker;
        let mut account_rename = self.account_rename.clone();
        let mut add_account_clicked = false;
        let mut account_action: Option<(AccountPlatform, PlatformAccountAction)> = None;
        let mut generate_platform = None;
        {
            let publication = &mut self.part_settings[part_index].publication;
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                for mode in [
                    PublishMode::Telegram,
                    PublishMode::Parser,
                    PublishMode::Emulator,
                ] {
                    selectable_chip(ui, &mut publication.mode, mode, mode.label());
                }
            });
            ui.add_space(8.0);
            let telegram_mode = publication.mode == PublishMode::Telegram;
            let add_account_button = egui::Button::new(
                RichText::new("Добавить аккаунт")
                    .size(11.0)
                    .color(INPUT_TEXT)
                    .strong(),
            )
            .fill(Color32::WHITE)
            .rounding(7.0)
            .min_size(Vec2::new(ui.available_width(), 28.0));
            if ui.add(add_account_button).clicked() {
                add_account_clicked = true;
            }
            ui.add_space(8.0);
            let can_regenerate_preview = gemini_preview_regeneration_ready(publication);
            let preview_text_generating =
                description_generating == Some(GeneratedTextTarget::PreviewText);
            let can_generate_preview_text = description_generating.is_none() && subtitles_ready;
            if let Some(action) = draw_publication_preview_controls(
                ui,
                &publication.preview,
                &mut publication.preview_text,
                &mut publication.preview_keywords,
                preview_menu_open,
                preview_generating,
                source_available,
                can_regenerate_preview,
                preview_text_generating,
                can_generate_preview_text,
            ) {
                preview_action = Some(action);
            }
            ui.add_space(8.0);
            if telegram_mode {
                draw_telegram_platform_accounts(
                    ui,
                    "Аккаунты TikTok",
                    &mut publication.tiktok.enabled,
                    &mut publication.tiktok.telegram,
                );
            } else if let Some(action) = draw_platform_accounts(
                ui,
                AccountPlatform::TikTok,
                &tiktok_accounts,
                &mut publication.tiktok.enabled,
                &mut publication.tiktok.accounts,
                &mut account_picker,
                &mut account_rename,
            ) {
                account_action = Some((AccountPlatform::TikTok, action));
            }
            if publication.tiktok.enabled {
                ui.add_space(8.0);
                if !telegram_mode {
                    ui.label(RichText::new("Доступ TikTok").size(11.0).color(MUTED));
                    ui.horizontal_wrapped(|ui| {
                        selectable_chip(
                            ui,
                            &mut publication.tiktok.visibility,
                            PublishVisibility::Public,
                            "Общедоступное",
                        );
                        selectable_chip(
                            ui,
                            &mut publication.tiktok.visibility,
                            PublishVisibility::Private,
                            "Только для себя",
                        );
                    });
                    ui.add_space(8.0);
                }
                ui.label(RichText::new("Описание TikTok").size(11.0).color(MUTED));
                ui.add(
                    egui::TextEdit::multiline(&mut publication.tiktok.description)
                        .char_limit(PUBLICATION_DESCRIPTION_LIMIT)
                        .hint_text(RichText::new("Текст под видео…").color(INPUT_HINT))
                        .text_color(INPUT_TEXT)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(6.0);
                ui.add(
                    egui::TextEdit::singleline(&mut publication.tiktok.keywords)
                        .char_limit(PUBLICATION_KEYWORDS_LIMIT)
                        .hint_text(RichText::new("Ввести ключевые слова...").color(INPUT_HINT))
                        .text_color(INPUT_TEXT)
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(6.0);
                let tiktok_can_generate = description_generating.is_none()
                    && subtitles_ready
                    && !publication.tiktok.keywords.trim().is_empty();
                let tiktok_gen_label = if description_generating
                    == Some(GeneratedTextTarget::Platform(UploadPlatform::TikTok))
                {
                    "Генерация описания…"
                } else {
                    "Сгенерировать описание"
                };
                let tiktok_gen_button = egui::Button::new(
                    RichText::new(tiktok_gen_label)
                        .size(11.0)
                        .color(INPUT_TEXT)
                        .strong(),
                )
                .fill(Color32::WHITE)
                .rounding(7.0)
                .min_size(Vec2::new(ui.available_width(), 28.0));
                if ui
                    .add_enabled(tiktok_can_generate, tiktok_gen_button)
                    .clicked()
                {
                    generate_platform = Some(UploadPlatform::TikTok);
                }
                if !telegram_mode {
                    ui.add_space(6.0);
                    toggle_chip(ui, &mut publication.tiktok.add_music, "Добавить музыку");
                }
            }
            ui.add_space(10.0);
            if telegram_mode {
                draw_telegram_platform_accounts(
                    ui,
                    "Аккаунты YouTube",
                    &mut publication.youtube.enabled,
                    &mut publication.youtube.telegram,
                );
            } else if let Some(action) = draw_platform_accounts(
                ui,
                AccountPlatform::YouTube,
                &youtube_accounts,
                &mut publication.youtube.enabled,
                &mut publication.youtube.accounts,
                &mut account_picker,
                &mut account_rename,
            ) {
                account_action = Some((AccountPlatform::YouTube, action));
            }
            if publication.youtube.enabled {
                ui.add_space(8.0);
                if !telegram_mode {
                    ui.label(
                        RichText::new("Доступ YouTube Shorts")
                            .size(11.0)
                            .color(MUTED),
                    );
                    ui.horizontal_wrapped(|ui| {
                        selectable_chip(
                            ui,
                            &mut publication.youtube.visibility,
                            PublishVisibility::Public,
                            "Общедоступное",
                        );
                        selectable_chip(
                            ui,
                            &mut publication.youtube.visibility,
                            PublishVisibility::Private,
                            "Только для себя",
                        );
                    });
                    ui.add_space(8.0);
                }
                ui.label(
                    RichText::new("Описание YouTube Shorts")
                        .size(11.0)
                        .color(MUTED),
                );
                ui.add(
                    egui::TextEdit::multiline(&mut publication.youtube.description)
                        .char_limit(PUBLICATION_DESCRIPTION_LIMIT)
                        .hint_text(RichText::new("Текст под видео…").color(INPUT_HINT))
                        .text_color(INPUT_TEXT)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(6.0);
                ui.add(
                    egui::TextEdit::singleline(&mut publication.youtube.keywords)
                        .char_limit(PUBLICATION_KEYWORDS_LIMIT)
                        .hint_text(RichText::new("Ввести ключевые слова...").color(INPUT_HINT))
                        .text_color(INPUT_TEXT)
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(6.0);
                let youtube_can_generate = description_generating.is_none()
                    && subtitles_ready
                    && !publication.youtube.keywords.trim().is_empty();
                let youtube_gen_label = if description_generating
                    == Some(GeneratedTextTarget::Platform(UploadPlatform::YouTube))
                {
                    "Генерация описания…"
                } else {
                    "Сгенерировать описание"
                };
                let youtube_gen_button = egui::Button::new(
                    RichText::new(youtube_gen_label)
                        .size(11.0)
                        .color(INPUT_TEXT)
                        .strong(),
                )
                .fill(Color32::WHITE)
                .rounding(7.0)
                .min_size(Vec2::new(ui.available_width(), 28.0));
                if ui
                    .add_enabled(youtube_can_generate, youtube_gen_button)
                    .clicked()
                {
                    generate_platform = Some(UploadPlatform::YouTube);
                }
            }
            ui.add_space(10.0);
            if let Some(action) = draw_platform_accounts(
                ui,
                AccountPlatform::Gemini,
                &gemini_accounts,
                &mut publication.gemini.enabled,
                &mut publication.gemini.accounts,
                &mut account_picker,
                &mut account_rename,
            ) {
                account_action = Some((AccountPlatform::Gemini, action));
            }
        }
        self.account_picker = account_picker;
        self.account_rename = account_rename;
        if let Some(platform) = generate_platform {
            self.start_description_generation(platform);
        }
        if add_account_clicked {
            self.choose_account_cookies();
        }
        if let Some((platform, action)) = account_action {
            match action {
                PlatformAccountAction::Delete(id) => self.delete_publish_account(platform, &id),
                PlatformAccountAction::Rename { id, name } => {
                    self.rename_publish_account(platform, &id, &name);
                }
            }
        }
        if let Some(action) = preview_action {
            match action {
                PreviewUiAction::ToggleMenu => self.toggle_preview_menu(),
                PreviewUiAction::ChoosePhoto => self.choose_preview_photo(),
                PreviewUiAction::Generate => self.start_preview_generation(),
                PreviewUiAction::RegenerateWithGemini => {
                    self.regenerate_preview_with_gemini();
                }
                PreviewUiAction::GenerateText => self.start_preview_text_generation(),
                PreviewUiAction::Clear => self.clear_preview(),
            }
        }
        ui.add_space(8.0);
        if self.current_part().output_folder.trim().is_empty() {
            ui.label(
                RichText::new(
                    "Папка экспорта не выбрана: ролики будут в очереди и удалятся после публикации.",
                )
                .size(11.0)
                .color(MUTED),
            );
        } else {
            ui.label(
                RichText::new("Ролики сохранятся в папку экспорта и будут опубликованы.")
                    .size(11.0)
                    .color(MUTED),
            );
        }
    }

    fn draw_settings_card(&mut self, ui: &mut egui::Ui) {
        let source_available = self.source_video_selected();
        ui.horizontal(|ui| {
            section_title(ui, "", "Обработка", "Формат, нарезка и оформление");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled(
                    source_available,
                    egui::Checkbox::new(
                        &mut self.processing_expanded,
                        RichText::new("Добавить").color(TEXT),
                    ),
                );
            });
        });
        if !self.processing_expanded {
            return;
        }

        ui.add_space(8.0);

        let has_banner = Path::new(self.current_part().banner_path.trim()).is_file();
        let subtitles_ready = source_available && self.selected_subtitles_ready();
        let color_picker_position = self.color_picker_position;
        let intro_generating = self.intro_generating;
        let mut detect_intro = false;
        {
            let part = self.current_part_mut();
            if has_banner {
                ui.add_space(8.0);
                ui.label(RichText::new("Наложение баннера").size(11.0).color(MUTED));
                ui.horizontal_wrapped(|ui| {
                    selectable_chip(
                        ui,
                        &mut part.banner_mode,
                        BannerMode::LoopBottom,
                        "Внизу, в цикле",
                    );
                    selectable_chip(
                        ui,
                        &mut part.banner_mode,
                        BannerMode::CenterPause,
                        "Один раз по центру",
                    );
                });
                ui.add_space(6.0);
                toggle_chip(ui, &mut part.banner_remove_green, "Удалить зелёный фон");
            }
            ui.add_space(8.0);
            ui.label(RichText::new("Цвет фона видео").size(11.0).color(MUTED));
            ui.horizontal_wrapped(|ui| {
                selectable_chip(ui, &mut part.background, BackgroundMode::Blur, "Размытие");
                selectable_chip(ui, &mut part.background, BackgroundMode::Black, "Чёрный");
                selectable_chip(
                    ui,
                    &mut part.background,
                    BackgroundMode::Fullscreen,
                    "Во весь экран",
                );
            });
            ui.add_space(8.0);
            let speed_value_width = 40.0;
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
                        RichText::new(format!("{:.1}×", part.speed))
                            .color(TEXT)
                            .strong(),
                    ),
                );
                ui.scope(|ui| {
                    ui.spacing_mut().slider_width = slider_width;
                    let response = ui.add(
                        egui::Slider::new(&mut part.speed, 1.0..=5.0)
                            .step_by(0.1)
                            .show_value(false),
                    );
                    if response.changed() {
                        part.speed = (part.speed.clamp(1.0, 5.0) * 10.0).round() / 10.0;
                    }
                });
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                toggle_chip_enabled(
                    ui,
                    &mut part.use_subtitles,
                    subtitles_ready,
                    "Добавить субтитры",
                );
                toggle_chip_enabled(ui, &mut part.censor, subtitles_ready, "Добавить цензуру");
                let intro_label = if intro_generating {
                    "Qwen ищет заставку и рекламу…"
                } else {
                    "Вырезать заставку и рекламу"
                };
                let intro_button = egui::Button::new(
                    RichText::new(intro_label)
                        .size(11.0)
                        .color(if subtitles_ready && !intro_generating {
                            INPUT_TEXT
                        } else {
                            Color32::from_rgb(150, 155, 165)
                        })
                        .strong(),
                )
                .fill(Color32::WHITE)
                .rounding(7.0);
                if ui
                    .add_enabled(
                        source_available && subtitles_ready && !intro_generating,
                        intro_button,
                    )
                    .clicked()
                {
                    detect_intro = true;
                }
            });
            // Оформление субтитров настраивается только при включённых субтитрах.
            let subtitle_style_enabled = part.use_subtitles;
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Цвет субтитров").size(11.0).color(MUTED));
                color_field_enabled(
                    ui,
                    &mut part.subtitle_color,
                    color_picker_position,
                    subtitle_style_enabled,
                );
                ui.add_enabled(
                    subtitle_style_enabled,
                    egui::Checkbox::new(
                        &mut part.subtitle_outline,
                        RichText::new("Обводка").color(TEXT),
                    ),
                );
                ui.label(RichText::new("Цвет обводки").size(11.0).color(MUTED));
                color_field_enabled(
                    ui,
                    &mut part.subtitle_outline_color,
                    color_picker_position,
                    subtitle_style_enabled,
                );
            });
        }
        if detect_intro {
            self.start_intro_detection();
        }
        ui.add_space(8.0);
        let part = self.current_part_mut();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Заголовок").size(11.0).color(MUTED));
            ui.add(
                egui::TextEdit::singleline(&mut part.header)
                    .char_limit(HEADER_TEXT_LIMIT)
                    .hint_text(RichText::new("Текст сверху…").color(INPUT_HINT))
                    .text_color(INPUT_TEXT)
                    .desired_width(f32::INFINITY),
            );
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Середина").size(11.0).color(MUTED));
            ui.add(
                egui::TextEdit::singleline(&mut part.center)
                    .char_limit(CENTER_TEXT_LIMIT)
                    .hint_text(RichText::new("Текст по центру…").color(INPUT_HINT))
                    .text_color(INPUT_TEXT)
                    .desired_width(f32::INFINITY),
            );
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Подвал").size(11.0).color(MUTED));
            ui.add(
                egui::TextEdit::singleline(&mut part.footer)
                    .char_limit(FOOTER_TEXT_LIMIT)
                    .hint_text(RichText::new("Текст снизу…").color(INPUT_HINT))
                    .text_color(INPUT_TEXT)
                    .desired_width(f32::INFINITY),
            );
        });
        // Цвет текста настраивается, только если есть хоть одна надпись:
        // заголовок, подвал или надпись по центру.
        let text_style_enabled = !part.header.trim().is_empty()
            || !part.footer.trim().is_empty()
            || !part.center.trim().is_empty();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Цвет текста").size(11.0).color(MUTED));
            color_field_enabled(
                ui,
                &mut part.text_color,
                color_picker_position,
                text_style_enabled,
            );
            ui.add_enabled(
                text_style_enabled,
                egui::Checkbox::new(&mut part.text_outline, RichText::new("Обводка").color(TEXT)),
            );
            ui.label(RichText::new("Цвет обводки").size(11.0).color(MUTED));
            color_field_enabled(
                ui,
                &mut part.text_outline_color,
                color_picker_position,
                text_style_enabled,
            );
        });
    }

    fn draw_zalipalki_card(&mut self, ui: &mut egui::Ui) {
        let selected_part = self.selected_part;
        let source_available = self.source_video_selected();
        let mut enabled = self.current_part().zalipalki.enabled;
        ui.horizontal(|ui| {
            section_title(ui, "", "Залипалки", "Анимированная залипалка");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(
                        source_available,
                        egui::Checkbox::new(&mut enabled, RichText::new("Добавить").color(TEXT)),
                    )
                    .changed()
                {
                    if let Some(settings) = self.part_settings.get_mut(selected_part) {
                        settings.zalipalki.enabled = enabled;
                    }
                    self.zalipalka_paused = true;
                    self.zalipalka_built = None;
                }
            });
        });
        if !enabled {
            for gif in &mut self.zalipalka_gifs {
                gif.hover_started = None;
            }
            return;
        }

        ui.add_space(6.0);
        self.ensure_run_tabs(selected_part);
        let run_count = self.needed_runs(selected_part);
        let run_schedule = self.run_plan(
            selected_part,
            &self.part_settings[selected_part].zalipalki.runs,
        );
        ui.label(
            RichText::new("Настройте каждый запуск отдельно")
                .size(11.0)
                .color(MUTED),
        );
        ui.horizontal_wrapped(|ui| {
            for index in 0..run_count {
                let seconds = run_schedule
                    .get(index)
                    .map(|(_, seconds)| seconds.round() as u32)
                    .unwrap_or_default();
                let selected = self.current_run_index() == index;
                let mut button = egui::Button::new(
                    RichText::new(format!("Повтор {} · {} с", index + 1, seconds))
                        .size(11.0)
                        .color(INPUT_TEXT),
                )
                .fill(Color32::WHITE)
                .rounding(7.0);
                if selected {
                    button = button.stroke(Stroke::new(1.5_f32, ACCENT));
                }
                if ui.add(button).clicked() {
                    self.part_settings[selected_part].zalipalki.selected_run = index;
                    self.zalipalka_built = None;
                }
            }
        });

        ui.add_space(6.0);
        let run_index = self.current_run_index();
        let current_kind = self.current_run().kind;
        let mut chosen = None;
        let card_width = ((ui.available_width() - 8.0) / zalipalki::PRESET_COUNT as f32).floor();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (index, preset) in zalipalki::PRESETS.iter().enumerate() {
                let selected = current_kind == preset.kind;
                let (rect, response) =
                    ui.allocate_exact_size(Vec2::new(card_width, 64.0), egui::Sense::click());
                let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                let hovering = response.hovered();
                let gif = &mut self.zalipalka_gifs[index];
                if hovering {
                    if gif.hover_started.is_none() {
                        gif.hover_started = Some(Instant::now());
                        gif.uploaded_frame = usize::MAX;
                    }
                    if let Some(frames) = gif.frames.as_ref().filter(|frames| !frames.is_empty()) {
                        let started = gif.hover_started.unwrap_or_else(Instant::now);
                        let elapsed = Instant::now().saturating_duration_since(started);
                        let frame_index = gif_frame_at(frames, elapsed);
                        if frame_index != gif.uploaded_frame {
                            let image = egui::ColorImage::from_rgba_unmultiplied(
                                [ZALIPALKA_GIF_SIZE as usize, ZALIPALKA_GIF_SIZE as usize],
                                &frames[frame_index].rgba,
                            );
                            match &mut gif.texture {
                                Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                                None => {
                                    gif.texture = Some(ui.ctx().load_texture(
                                        format!("zalipalka-gif-{index}"),
                                        image,
                                        egui::TextureOptions::LINEAR,
                                    ))
                                }
                            }
                            gif.uploaded_frame = frame_index;
                        }
                    }
                } else if gif.hover_started.take().is_some() {
                    gif.uploaded_frame = usize::MAX;
                }
                let gif_texture = if hovering {
                    gif.texture.as_ref().map(|texture| texture.id())
                } else {
                    None
                };
                let painter = ui.painter();
                painter.rect_filled(
                    rect,
                    9.0,
                    if selected {
                        Color32::from_rgb(38, 33, 62)
                    } else {
                        PANEL_LIGHT
                    },
                );
                painter.rect_stroke(
                    rect,
                    9.0,
                    Stroke::new(
                        if selected { 1.6_f32 } else { 1.0_f32 },
                        if selected {
                            ACCENT
                        } else {
                            Color32::from_rgb(48, 55, 68)
                        },
                    ),
                );
                let image_rect =
                    egui::Rect::from_min_size(rect.min + Vec2::splat(6.0), Vec2::splat(52.0));
                if let Some(texture_id) = gif_texture {
                    painter.image(
                        texture_id,
                        image_rect,
                        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                } else if let Some(texture) = self.zalipalka_preset_textures.get(index) {
                    painter.image(
                        texture.id(),
                        image_rect,
                        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                painter.text(
                    egui::pos2(image_rect.right() + 8.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    preset.title,
                    egui::FontId::proportional(11.0),
                    if selected { TEXT } else { MUTED },
                );
                if response.clicked() {
                    chosen = Some(preset.kind);
                }
            }
        });

        if let Some(kind) = chosen {
            if kind != current_kind {
                let palette = zalipalki::preset(kind).palette;
                if let Some(settings) = self.part_settings.get_mut(selected_part) {
                    let run = &mut settings.zalipalki.runs[run_index];
                    run.kind = kind;
                    run.palette = palette;
                    run.params = ZalipalkaParams::defaults(kind);
                    run.seed = zalipalki::run_seed(kind, selected_part, run_index);
                }
                self.zalipalka_built = None;
            }
        }

        let kind = self.current_run().kind;
        let mut params = self.current_run().params;
        let before = params;
        let mut changed = false;

        let (count_min, count_max) = kind.count_range();
        let mut count = params.count as f32;
        let count_label = match kind {
            ZalipalkaKind::Dome => "Количество шариков",
            ZalipalkaKind::Coil => "Количество колец",
        };
        if zalipalka_slider(
            ui,
            count_label,
            &mut count,
            count_min as f32,
            count_max as f32,
            0,
        ) {
            params.count = count.round() as u32;
            changed = true;
        }
        if kind == ZalipalkaKind::Coil
            && zalipalka_slider(ui, "Размер дырок", &mut params.gap, 0.5, 1.0, 2)
        {
            changed = true;
        }
        if kind == ZalipalkaKind::Dome
            && zalipalka_slider(ui, "Размер шариков", &mut params.size, 2.0, 34.0, 1)
        {
            changed = true;
        }
        if zalipalka_slider(ui, "Гравитация", &mut params.gravity, 0.0, 3500.0, 0) {
            changed = true;
        }
        if zalipalka_slider(ui, "Скорость", &mut params.speed, 0.2, 2.0, 2) {
            changed = true;
        }
        if zalipalka_slider(ui, "След", &mut params.trail, 0.0, 0.95, 2) {
            changed = true;
        }

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Перезапуск").size(11.0).color(MUTED));
            for value in [30_u32, 60, 90, 120] {
                let selected = params.restart_secs == value;
                let mut button = egui::Button::new(
                    RichText::new(format!("{value} с"))
                        .size(11.0)
                        .color(INPUT_TEXT),
                )
                .fill(Color32::WHITE)
                .rounding(7.0);
                if selected {
                    button = button.stroke(Stroke::new(1.5_f32, ACCENT));
                }
                if ui.add(button).clicked() {
                    params.restart_secs = value;
                    changed = true;
                }
            }
        });

        ui.add_space(6.0);
        let button_padding = ui.spacing().button_padding.x;
        let minimum_button_width = ui.spacing().interact_size.x;
        let random_button_width = ui
            .fonts(|fonts| {
                fonts
                    .layout_no_wrap(
                        "Рандом".to_owned(),
                        egui::FontId::proportional(11.0),
                        INPUT_TEXT,
                    )
                    .size()
                    .x
                    + 2.0 * button_padding
            })
            .max(minimum_button_width);
        let default_button_width = ui
            .fonts(|fonts| {
                fonts
                    .layout_no_wrap(
                        "По умолчанию".to_owned(),
                        egui::FontId::proportional(11.0),
                        INPUT_TEXT,
                    )
                    .size()
                    .x
                    + 2.0 * button_padding
            })
            .max(minimum_button_width);
        let buttons_width =
            random_button_width + ui.spacing().item_spacing.x + default_button_width;
        ui.horizontal(|ui| {
            ui.add_space(((ui.available_width() - buttons_width) * 0.5).max(0.0));
            let random_button =
                egui::Button::new(RichText::new("Рандом").size(11.0).color(INPUT_TEXT))
                    .fill(Color32::WHITE)
                    .rounding(7.0);
            if ui.add(random_button).clicked() {
                let seed = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|duration| duration.as_nanos() as u64)
                    .unwrap_or(42);
                let mut rng = ZalipalkaRng::new(seed);
                zalipalki::randomize_params(&mut params, kind, &mut rng);
                changed = true;
            }
            let default_button =
                egui::Button::new(RichText::new("По умолчанию").size(11.0).color(INPUT_TEXT))
                    .fill(Color32::WHITE)
                    .rounding(7.0);
            if ui.add(default_button).clicked() {
                params = ZalipalkaParams::defaults(kind);
                changed = true;
            }
        });

        if changed {
            let structural = before.count != params.count
                || before.size != params.size
                || before.gap != params.gap
                || before.restart_secs != params.restart_secs;
            if let Some(settings) = self.part_settings.get_mut(selected_part) {
                settings.zalipalki.runs[run_index].params = params;
            }
            if structural {
                self.zalipalka_built = None;
            }
        }
    }

    fn draw_zalipalka_sim_card(&mut self, ui: &mut egui::Ui) {
        section_title(
            ui,
            "",
            "Симуляция залипалки",
            "Предпросмотр выбранного повтора",
        );
        ui.add_space(8.0);
        let width = ui.available_width();
        let side = (width.min(ZALIPALKA_SIM_SIZE as f32).max(120.0) - 3.0).max(120.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, side), egui::Sense::hover());
        let square = egui::Rect::from_center_size(rect.center(), Vec2::splat(side));
        ui.painter()
            .rect_filled(square, 10.0, Color32::from_rgb(10, 12, 16));
        if let Some(texture) = &self.zalipalka_texture {
            paint_clipped_texture(
                ui,
                texture,
                square,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                square,
                10.0,
            );
        }
        ui.painter().rect_stroke(
            square,
            10.0,
            Stroke::new(1.0_f32, Color32::from_rgb(48, 55, 68)),
        );
        // Кнопка пуска/паузы — под окном симуляции, на фиксированном отступе.
        ui.add_space(10.0);
        ui.vertical_centered(|ui| {
            let toggle = self.zalipalka_paused;
            if draw_play_pause_button(ui, toggle, true) {
                self.zalipalka_paused = !self.zalipalka_paused;
            }
        });
    }

    fn draw_part_selector(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        let mut add_part = false;
        let mut remove_part = false;
        let mut clicked_part = None;
        ui.horizontal_wrapped(|ui| {
            let current_slot = self.current_part().slot;
            ui.label(
                RichText::new(format!(
                    "Настройки нарезки {} из {}",
                    current_slot + 1,
                    self.segments_total
                ))
                .size(11.0)
                .color(MUTED),
            );
            for index in 0..self.parts.min(self.part_settings.len()) {
                let selected = self.selected_part == index;
                // На вкладке — исходный номер нарезки: он совпадает с номером
                // в имени файла и не сдвигается, когда соседние обработаны.
                let mut button = egui::Button::new(
                    RichText::new((self.part_settings[index].slot + 1).to_string())
                        .size(11.0)
                        .color(INPUT_TEXT)
                        .strong(),
                )
                .fill(Color32::WHITE)
                .min_size(Vec2::new(QUEUE_TAB_WIDTH, QUEUE_TAB_HEIGHT))
                .rounding(7.0);
                if selected {
                    button = button.stroke(Stroke::new(2.0_f32, ACCENT));
                }
                if ui.add(button).clicked() {
                    clicked_part = Some(index);
                }
            }
            if ui
                .add_enabled(
                    self.parts < MAX_PARTS && self.source_video_selected(),
                    egui::Button::new(RichText::new("+").size(11.0).color(INPUT_TEXT).strong())
                        .fill(Color32::WHITE)
                        .min_size(Vec2::new(QUEUE_TAB_WIDTH, QUEUE_TAB_HEIGHT))
                        .rounding(7.0),
                )
                .clicked()
            {
                add_part = true;
            }
        });
        if let Some(index) = clicked_part {
            self.select_part(index);
        }
        if add_part {
            self.cancel_text_generation();
            self.cancel_preview_generation();
            self.parts = (self.parts + 1).clamp(1, MAX_PARTS);
            self.sync_part_settings();
            self.reset_slots();
            self.select_part(self.parts - 1);
            self.zalipalka_built = None;
            self.sync_current_video_settings();
        }
        if self.parts > 1 {
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Удалить нарезку")
                                .size(11.0)
                                .color(INPUT_TEXT),
                        )
                        .fill(Color32::WHITE)
                        .rounding(7.0),
                    )
                    .clicked()
                {
                    remove_part = true;
                }
            });
        }
        if remove_part {
            let index = self
                .selected_part
                .min(self.part_settings.len().saturating_sub(1));
            if self.parts > 1 && index < self.part_settings.len() {
                self.cancel_text_generation();
                let removed = self.part_settings.remove(index);
                remove_generated_preview(&removed.publication.preview);
                self.parts = self.parts.saturating_sub(1);
                self.part_settings.truncate(self.parts);
                self.cancel_preview_generation();
                self.preview_menu_open = false;
                self.sync_part_settings();
                self.reset_slots();
                self.selected_part = self.selected_part.min(self.parts.saturating_sub(1));
                self.reload_selected_banner_preview();
                self.zalipalka_built = None;
                self.sync_current_video_settings();
            }
        }
    }

    fn draw_preview_card(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "", "Предпросмотр", "Вертикальный формат");
        let ctx = ui.ctx().clone();
        self.sync_preview_image_texture(&ctx);
        ui.add_space(10.0);
        // Фон превью можно выбрать, только когда превью загружено и пока
        // не генерируется новое.
        let background_enabled = self.preview_image_texture.is_some() && !self.preview_generating;
        ui.add_enabled_ui(background_enabled, |ui| {
            let label_color = if background_enabled {
                MUTED
            } else {
                MUTED.gamma_multiply(0.55)
            };
            ui.label(
                RichText::new("Цвет фона превью")
                    .size(11.0)
                    .color(label_color),
            );
            ui.horizontal_wrapped(|ui| {
                let background = &mut self.current_part_mut().publication.preview_background;
                selectable_chip(ui, background, BackgroundMode::Blur, "Размытие");
                selectable_chip(ui, background, BackgroundMode::Black, "Чёрный");
                selectable_chip(ui, background, BackgroundMode::Fullscreen, "Во весь экран");
            });
        });
        let part = self.current_part();
        ui.add_space(18.0);
        let content_width = ui.available_width();
        // Подписи ближе к полю, чем к кнопкам выбора фона, но не вплотную.
        let label_height = 19.0;
        let preview_scale = 204.0 / 224.0;
        let phone_size = Vec2::new(128.0 * preview_scale, 224.0 * preview_scale);
        // Отступ телефонов от краёв тёмного поля одинаковый со всех сторон:
        // сверху, снизу и по бокам. Высота поля подстраивается под него.
        let inset = 10.0_f32.min(((content_width - phone_size.x * 2.0) * 0.5).max(0.0));
        let panel_height = phone_size.y + inset * 2.0;
        let (block, _) = ui.allocate_exact_size(
            Vec2::new(content_width, label_height + panel_height),
            egui::Sense::hover(),
        );
        let panel = egui::Rect::from_min_max(
            egui::pos2(block.left(), block.top() + label_height),
            block.max,
        );
        ui.painter()
            .rect_filled(panel, 14.0, Color32::from_rgb(12, 14, 19));
        let side_inset = inset;
        let left_center_x = panel.left() + side_inset + phone_size.x * 0.5;
        let right_center_x = panel.right() - side_inset - phone_size.x * 0.5;
        let phone_center_y = panel.center().y;
        let preview =
            egui::Rect::from_center_size(egui::pos2(left_center_x, phone_center_y), phone_size);
        let right_preview =
            egui::Rect::from_center_size(egui::pos2(right_center_x, phone_center_y), phone_size);
        // Подписи центрируются по горизонтали: центр каждой находится ровно
        // над центром своего телефона.
        let label_y = block.top() + 7.0;
        for (center_x, label) in [(left_center_x, "Вид видео"), (right_center_x, "Превью")]
        {
            ui.painter().text(
                egui::pos2(center_x, label_y),
                egui::Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional(11.0),
                MUTED,
            );
        }
        let (screen, screen_rounding) = paint_phone_body(ui, preview, preview_scale);
        let (right_screen, right_screen_rounding) =
            paint_phone_body(ui, right_preview, preview_scale);
        // В телефоне «Вид видео» показывается настоящее видео (последний
        // декодированный кадр), а фон настраивается так же, как у готового ролика.
        let frame_texture = self
            .video_frame_texture
            .as_ref()
            .or(self.preview_texture.as_ref());
        if let Some(texture) = frame_texture {
            let image_size = texture.size_vec2();
            let horizontal = image_size.x > image_size.y;
            let image_aspect = image_size.x / image_size.y;
            let preview_aspect = preview.width() / preview.height();
            let full_uv = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
            let cover_uv = if image_aspect > preview_aspect {
                let visible_width = preview_aspect / image_aspect;
                egui::Rect::from_min_max(
                    egui::pos2((1.0 - visible_width) * 0.5, 0.0),
                    egui::pos2((1.0 + visible_width) * 0.5, 1.0),
                )
            } else {
                let visible_height = image_aspect / preview_aspect;
                egui::Rect::from_min_max(
                    egui::pos2(0.0, (1.0 - visible_height) * 0.5),
                    egui::pos2(1.0, (1.0 + visible_height) * 0.5),
                )
            };
            let fit_scale = (preview.width() / image_size.x).min(preview.height() / image_size.y);
            let fitted_rect =
                egui::Rect::from_center_size(preview.center(), image_size * fit_scale);
            match part.background {
                BackgroundMode::Blur if horizontal => {
                    let blur_texture = self
                        .video_blur_texture
                        .as_ref()
                        .or(self.preview_blur_texture.as_ref());
                    if let Some(blur) = blur_texture {
                        paint_clipped_texture(ui, blur, preview, full_uv, screen, 0.0);
                    }
                    paint_clipped_texture(ui, texture, fitted_rect, full_uv, screen, 0.0);
                }
                BackgroundMode::Fullscreen => {
                    paint_clipped_texture(ui, texture, preview, cover_uv, screen, 0.0);
                }
                _ => {
                    if horizontal {
                        paint_clipped_texture(ui, texture, fitted_rect, full_uv, screen, 0.0);
                    } else {
                        paint_clipped_texture(ui, texture, preview, cover_uv, screen, 0.0);
                    }
                }
            }
        } else {
            paint_phone_placeholder(ui, screen, preview_scale);
        }
        let toggle_play = ui
            .interact(
                screen,
                ui.id().with("preview-video-toggle"),
                egui::Sense::click(),
            )
            .clicked();
        if part.zalipalki.enabled {
            let preset_index = zalipalki::preset_index(self.current_run().kind);
            if let Some(texture) = self.zalipalka_preset_textures.get(preset_index) {
                let zalipalka_rect = zalipalka_preview_rect(screen);
                let rounding = (zalipalka_rect.width() * ZALIPALKA_CORNER_RADIUS
                    / ZALIPALKA_OUTPUT_SIZE as f32)
                    .clamp(3.0, 18.0);
                paint_clipped_texture(
                    ui,
                    texture,
                    zalipalka_rect,
                    egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    screen,
                    rounding,
                );
            }
        }
        let banner_centered = part.banner_mode == BannerMode::CenterPause;
        let banner_rect = self.banner_source_size.map(|source_size| {
            if banner_centered {
                centered_banner_preview_rect(screen, source_size)
            } else {
                fitted_banner_preview_rect(screen, source_size)
            }
        });
        let banner_texture = if part.banner_remove_green {
            self.banner_preview_keyed_texture.as_ref()
        } else {
            self.banner_preview_texture.as_ref()
        };
        if let (Some(texture), Some(banner_rect)) = (banner_texture, banner_rect) {
            paint_clipped_texture(
                ui,
                texture,
                banner_rect,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                screen,
                0.0,
            );
        }
        let font_size = 9.0;
        let line_height = font_size * 1.2;
        let header_lines =
            wrap_preview_text(&part.header, PREVIEW_TEXT_LINE_LIMIT, HEADER_TEXT_LIMIT);
        for (index, line) in header_lines.iter().enumerate() {
            paint_preview_text(
                ui.painter(),
                egui::pos2(
                    preview.center().x,
                    screen.top() + 6.0 * preview_scale + (index as f32 + 0.5) * line_height,
                ),
                line,
                egui::FontId::proportional(font_size),
                part.text_color,
                part.text_outline.then_some(part.text_outline_color),
                preview_scale,
            );
        }
        // Надпись по центру: ровно по центру экрана, строки выровнены по нему.
        let center_lines =
            wrap_preview_text(&part.center, PREVIEW_TEXT_LINE_LIMIT, CENTER_TEXT_LIMIT);
        for (index, line) in center_lines.iter().enumerate() {
            let offset = index as f32 - (center_lines.len() as f32 - 1.0) * 0.5;
            paint_preview_text(
                ui.painter(),
                egui::pos2(screen.center().x, screen.center().y + offset * line_height),
                line,
                egui::FontId::proportional(font_size),
                part.text_color,
                part.text_outline.then_some(part.text_outline_color),
                preview_scale,
            );
        }
        if part.use_subtitles {
            paint_preview_text(
                ui.painter(),
                egui::pos2(
                    preview.center().x,
                    screen.top() + screen.height() * (SUBTITLE_TOP_Y as f32 / 1920.0),
                ),
                "Субтитры",
                egui::FontId::proportional(font_size),
                part.subtitle_color,
                part.subtitle_outline.then_some(part.subtitle_outline_color),
                preview_scale,
            );
        }
        let footer_lines =
            wrap_preview_text(&part.footer, PREVIEW_TEXT_LINE_LIMIT, FOOTER_TEXT_LIMIT);
        let footer_bottom = if banner_centered {
            screen.bottom() - 2.0 * preview_scale
        } else {
            banner_rect
                .map(|rect| rect.top())
                .unwrap_or(screen.bottom())
                - 2.0 * preview_scale
        };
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
                part.text_color,
                part.text_outline.then_some(part.text_outline_color),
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
        // Правый телефон показывает выбранное превью или исходную заглушку.
        // Фон превью работает так же, как фон видео: у горизонтальной
        // картинки он размытый, чёрный или картинка обрезается во весь экран.
        let cover_background = part.publication.preview_background;
        if let Some(texture) = self.preview_image_texture.as_ref() {
            let image_size = texture.size_vec2();
            let image_aspect = image_size.x / image_size.y;
            let preview_aspect = right_preview.width() / right_preview.height();
            let full_uv = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
            let fill_uv = if image_aspect > preview_aspect {
                let visible_width = preview_aspect / image_aspect;
                egui::Rect::from_min_max(
                    egui::pos2((1.0 - visible_width) * 0.5, 0.0),
                    egui::pos2((1.0 + visible_width) * 0.5, 1.0),
                )
            } else {
                let visible_height = image_aspect / preview_aspect;
                egui::Rect::from_min_max(
                    egui::pos2(0.0, (1.0 - visible_height) * 0.5),
                    egui::pos2(1.0, (1.0 + visible_height) * 0.5),
                )
            };
            let horizontal = image_size.x >= image_size.y;
            match (horizontal, cover_background) {
                (true, BackgroundMode::Blur) if self.preview_image_blur_texture.is_some() => {
                    if let Some(blurred) = self.preview_image_blur_texture.as_ref() {
                        paint_clipped_texture(
                            ui,
                            blurred,
                            right_preview,
                            full_uv,
                            right_screen,
                            0.0,
                        );
                    }
                }
                (true, BackgroundMode::Black) => {
                    let fit_scale = (right_preview.width() / image_size.x)
                        .min(right_preview.height() / image_size.y);
                    let fitted = egui::Rect::from_center_size(
                        right_preview.center(),
                        image_size * fit_scale,
                    );
                    paint_clipped_texture(ui, texture, fitted, full_uv, right_screen, 0.0);
                }
                _ => {
                    paint_clipped_texture(ui, texture, right_preview, fill_uv, right_screen, 0.0);
                }
            }
        } else {
            paint_phone_placeholder(ui, right_screen, preview_scale);
        }
        paint_phone_frame_overlay(
            ui,
            right_preview,
            right_screen,
            13.0,
            right_screen_rounding,
            Color32::from_rgb(70, 75, 85),
        );
        if toggle_play {
            self.preview_playing = !self.preview_playing;
            self.preview_last_tick = Instant::now();
            self.preview_playhead
                .store(self.preview_time_secs.to_bits(), Ordering::Relaxed);
            if self.preview_playing {
                self.restart_preview_audio(self.preview_time_secs);
            } else {
                self.stop_preview_audio();
            }
        }
    }

    fn draw_queue_card(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "", "Экспорт", "Очередь обрабатывается в фоне");
        ui.add_space(8.0);
        let progress = ui.add(
            egui::ProgressBar::new(self.progress)
                .desired_height(28.0)
                .fill(ACCENT),
        );
        let progress_label = if self.failed {
            "Ошибка".to_owned()
        } else {
            format!("{:.0}%", self.progress * 100.0)
        };
        ui.painter().text(
            progress.rect.center(),
            egui::Align2::CENTER_CENTER,
            &progress_label,
            egui::FontId::proportional(11.0),
            Color32::BLACK,
        );
        ui.add_space(8.0);
        let subtitles_loading =
            matches!(self.current_subtitle_state(), Some(SubtitleState::Loading));
        let intro_generating = self.intro_generating;
        let start_label = if self.running {
            "ОБРАБОТКА…".to_owned()
        } else {
            "▶   ЗАПУСТИТЬ".to_owned()
        };
        ui.vertical_centered(|ui| {
            let button =
                egui::Button::new(RichText::new(start_label).color(Color32::WHITE).strong())
                    .fill(ACCENT)
                    .min_size(Vec2::new(172.0, 36.0));
            if ui
                .add_enabled(
                    !self.running && !subtitles_loading && !intro_generating,
                    button,
                )
                .clicked()
            {
                self.start();
            }
            if subtitles_loading {
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Дождитесь окончания загрузки субтитров.")
                        .size(10.0)
                        .color(MUTED),
                );
            }
        });
    }

    fn draw_log_card(&mut self, ui: &mut egui::Ui) {
        // Статус сессии — подпись под заголовком, как в остальных карточках.
        let status = lowercase_first_character(&self.log_message);
        ui.label(RichText::new("Журнал").size(14.0).strong().color(TEXT));
        ui.add(egui::Label::new(
            RichText::new(format!("Статус текущей сессии: {status}"))
                .size(10.0)
                .color(MUTED),
        ));
        ui.add_space(8.0);

        let mut clicked_item = None;
        let mut add_item = false;
        let mut remove_item = false;
        let (current_active, total_active) =
            queue_progress(&self.queue, self.selected_video_index());
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!(
                    "Настройка ролика {} из {}",
                    current_active, total_active
                ))
                .size(11.0)
                .color(MUTED),
            );
            for index in 0..self.queue.len() {
                let running = self.running_item == Some(index);
                let selected = self.selected_video_index() == index;
                let text_color = if running { ACCENT } else { INPUT_TEXT };
                let mut button = egui::Button::new(
                    RichText::new((index + 1).to_string())
                        .size(11.0)
                        .color(text_color)
                        .strong(),
                )
                .fill(Color32::WHITE)
                .min_size(Vec2::new(QUEUE_TAB_WIDTH, QUEUE_TAB_HEIGHT))
                .rounding(7.0);
                if selected {
                    button = button.stroke(Stroke::new(2.0_f32, ACCENT));
                }
                if ui.add(button).clicked() {
                    clicked_item = Some(index);
                }
            }
            if ui
                .add_enabled(
                    !self.running && self.queue.len() < MAX_QUEUE_ITEMS,
                    egui::Button::new(RichText::new("+").size(11.0).color(INPUT_TEXT).strong())
                        .fill(Color32::WHITE)
                        .min_size(Vec2::new(QUEUE_TAB_WIDTH, QUEUE_TAB_HEIGHT))
                        .rounding(7.0),
                )
                .clicked()
            {
                add_item = true;
            }
        });
        // Кнопку удаления показываем только когда есть что удалять; без неё
        // не оставляем пустую строку, иначе карточка выглядит выше нужного.
        if self.queue.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        !self.running,
                        egui::Button::new(
                            RichText::new("Удалить ролик").size(11.0).color(INPUT_TEXT),
                        )
                        .fill(Color32::WHITE)
                        .rounding(7.0),
                    )
                    .clicked()
                {
                    remove_item = true;
                }
            });
        }
        if let Some(index) = clicked_item {
            self.select_video(index);
        }
        if add_item && self.queue.len() < MAX_QUEUE_ITEMS {
            self.cancel_text_generation();
            self.cancel_preview_generation();
            self.cancel_intro_detection();
            self.sync_current_video_settings();
            self.queue.push(QueueItem::default());
            let index = self.queue.len() - 1;
            self.selected_video = index;
            self.load_video_settings(index);
            self.clear_video_preview();
            self.clear_banner_preview();
            self.set_log_message(format!(
                "Ролик {} добавлен в очередь. Выберите для него видео и папку экспорта.",
                index + 1
            ));
        }
        if remove_item {
            self.cancel_text_generation();
            self.cancel_preview_generation();
            self.cancel_intro_detection();
            self.preview_menu_open = false;
            self.sync_current_video_settings();
            let index = self.selected_video_index();
            let removed = self.queue.remove(index);
            for part in &removed.settings.part_settings {
                remove_generated_preview(&part.publication.preview);
            }
            self.subtitle_states.remove(&removed.id);
            self.selected_video = index.min(self.queue.len().saturating_sub(1));
            self.load_video_settings(self.selected_video);
            self.reload_selected_video_preview();
            self.reload_selected_banner_preview();
            self.set_log_message(format!(
                "Ролик удалён из очереди, осталось: {}.",
                self.queue.len()
            ));
        }
    }

    /// Карточка «Шкала видео» под предпросмотром: перетаскиваемая точка,
    /// серые вырезанные участки и кнопки «Вырезать» / «Вернуть» / пауза.
    fn draw_timeline_card(&mut self, ui: &mut egui::Ui) {
        let has_source = self.selected_source_file_exists();
        let total = self
            .video_duration_secs
            .filter(|total| has_source && total.is_finite() && *total > 0.0);
        let speed = self.current_part().speed.clamp(1.0, 5.0) as f64;
        let cuts = self.cuts.clone();
        let pending_start = self.pending_cut_start;
        let restore_mode = self.restore_mode;
        let current_time = self.preview_time_secs;
        let playing = self.preview_playing;
        let sound_on = self.preview_sound_on;

        let mut cut_clicked = false;
        let mut restore_clicked = false;
        let mut pause_clicked = false;
        let mut sound_clicked = false;
        let mut scrub_target: Option<f64> = None;
        let mut scrub_immediate = false;
        let mut drag_started = false;
        let mut drag_stopped = false;
        let mut restore_index: Option<usize> = None;
        let mut zoom_in_clicked = false;
        let mut zoom_out_clicked = false;

        let max_zoom = total.map_or(1.0, |total| {
            timeline_max_zoom(timeline_duration(total, speed))
        });
        self.timeline_zoom = self.timeline_zoom.clamp(1.0, max_zoom);
        let zoom = self.timeline_zoom;
        let viewport_width = ui.available_width();

        if let Some(total) = total {
            ui.add_space(10.0);
            let scroll_output = egui::ScrollArea::horizontal()
                .id_salt("timeline-scroll")
                .auto_shrink([false, true])
                .horizontal_scroll_offset(self.timeline_scroll_x)
                .show(ui, |ui| {
                    let timeline_width = viewport_width * zoom;
                    let (rect, response) = ui.allocate_exact_size(
                        Vec2::new(timeline_width, 46.0),
                        egui::Sense::click_and_drag(),
                    );
                    let painter = ui.painter();
                    let line_y = rect.top() + 15.0;
                    let side_inset = 9.0;
                    let label_gap = 8.0;
                    let label_font = egui::FontId::proportional(10.0);
                    let start_label = format_timecode(0.0);
                    let duration_label = format_timecode(effective_duration(total, &cuts) / speed);
                    let measure_label = |text: &str| {
                        ui.fonts(|fonts| {
                            fonts
                                .layout_no_wrap(text.to_owned(), label_font.clone(), TEXT)
                                .size()
                                .x
                        })
                    };
                    let start_label_width = measure_label(&start_label);
                    let duration_label_width = measure_label(&duration_label);
                    // Слева до подписи «0:00» и справа от итогового времени одинаковые
                    // отступы до краёв, а от подписей до концов шкалы — одинаковые зазоры.
                    let x_left = rect.left() + side_inset + start_label_width + label_gap;
                    let x_right = (rect.right() - side_inset - duration_label_width - label_gap)
                        .max(x_left + 1.0);
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(x_left, line_y - 2.0),
                            egui::pos2(x_right, line_y + 2.0),
                        ),
                        2.0,
                        ACCENT,
                    );
                    let cuts_rects: Vec<(usize, egui::Rect)> = cuts
                        .iter()
                        .enumerate()
                        .filter_map(|(index, cut)| {
                            let cut = cut.normalized(total)?;
                            let x0 = timeline_time_to_x(cut.start, total, x_left, x_right);
                            let x1 = timeline_time_to_x(cut.end, total, x_left, x_right);
                            Some((
                                index,
                                egui::Rect::from_min_max(
                                    egui::pos2(x0.min(x1), line_y - 5.0),
                                    egui::pos2(x0.max(x1), line_y + 5.0),
                                ),
                            ))
                        })
                        .collect();
                    let hover_pos = response.hover_pos();
                    let hovered_cut = if restore_mode {
                        hover_pos.and_then(|pos| {
                            cuts_rects
                                .iter()
                                .find(|(_, cut_rect)| {
                                    cut_rect.expand2(Vec2::new(4.0, 10.0)).contains(pos)
                                })
                                .map(|(index, _)| *index)
                        })
                    } else {
                        None
                    };
                    for (index, cut_rect) in &cuts_rects {
                        let color = if hovered_cut == Some(*index) {
                            Color32::from_rgb(160, 166, 180)
                        } else {
                            CUT_GRAY
                        };
                        painter.rect_filled(*cut_rect, 3.0, color);
                    }
                    if let Some(start) = pending_start {
                        let x = timeline_time_to_x(start, total, x_left, x_right);
                        painter.rect_filled(
                            egui::Rect::from_min_max(
                                egui::pos2(x - 1.5, line_y - 11.0),
                                egui::pos2(x + 1.5, line_y + 11.0),
                            ),
                            1.5,
                            Color32::from_rgb(158, 164, 178),
                        );
                    }
                    let timeline_span = timeline_duration(total, speed);
                    // Шаг засечек подбирается по видимой части шкалы, поэтому при
                    // увеличении появляются более частые отметки.
                    let step = timeline_tick_step(timeline_span / f64::from(zoom));
                    let tick_count = (timeline_span / step).floor().max(0.0) as usize;
                    let visible = painter.clip_rect();
                    for index in 1..=tick_count.min(4000) {
                        let tick = index as f64 * step;
                        if tick > timeline_span + 1e-6 {
                            break;
                        }
                        let x = x_left
                            + (x_right - x_left) * (tick / timeline_span).clamp(0.0, 1.0) as f32;
                        if x < visible.left() - 40.0 || x > visible.right() + 40.0 {
                            continue;
                        }
                        painter.line_segment(
                            [egui::pos2(x, line_y + 4.0), egui::pos2(x, line_y + 8.0)],
                            Stroke::new(1.0_f32, MUTED),
                        );
                        painter.text(
                            egui::pos2(x, line_y + 18.0),
                            egui::Align2::CENTER_CENTER,
                            format_timecode(tick),
                            egui::FontId::proportional(9.0),
                            MUTED,
                        );
                    }
                    painter.text(
                        egui::pos2(x_left - label_gap, line_y),
                        egui::Align2::RIGHT_CENTER,
                        &start_label,
                        label_font.clone(),
                        TEXT,
                    );
                    painter.text(
                        egui::pos2(x_right + label_gap, line_y),
                        egui::Align2::LEFT_CENTER,
                        &duration_label,
                        label_font,
                        TEXT,
                    );
                    let dot_x =
                        timeline_time_to_x(current_time.clamp(0.0, total), total, x_left, x_right);
                    let dot_center = egui::pos2(dot_x, line_y);
                    painter.circle_filled(dot_center, 7.0, Color32::WHITE);
                    painter.circle_stroke(dot_center, 7.0, Stroke::new(3.0_f32, ACCENT));

                    if restore_mode {
                        if hovered_cut.is_some() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if response.clicked() {
                            if let Some(pos) = response.interact_pointer_pos().or(hover_pos) {
                                restore_index = cuts_rects
                                    .iter()
                                    .find(|(_, cut_rect)| {
                                        cut_rect.expand2(Vec2::new(4.0, 10.0)).contains(pos)
                                    })
                                    .map(|(index, _)| *index);
                            }
                        }
                    } else {
                        if response.hovered() || response.dragged() {
                            ui.ctx().set_cursor_icon(if response.dragged() {
                                egui::CursorIcon::Grabbing
                            } else {
                                egui::CursorIcon::Grab
                            });
                        }
                        if response.drag_started() {
                            drag_started = true;
                        }
                        if response.drag_stopped() {
                            drag_stopped = true;
                        }
                        if response.dragged() || response.clicked() {
                            if let Some(pos) = response.interact_pointer_pos() {
                                scrub_target =
                                    Some(timeline_x_to_time(pos.x, total, x_left, x_right));
                                scrub_immediate = response.clicked() || response.drag_started();
                            }
                        }
                    }
                });
            self.timeline_scroll_x = scroll_output.state.offset.x;
            let inner = scroll_output.inner_rect;
            // Ctrl + колесо масштабирует шкалу вокруг курсора, колесо двигает
            // увеличенную шкалу по горизонтали.
            if ui.rect_contains_pointer(inner) {
                let (wheel_y, zoom_delta, pointer) = ui.input(|input| {
                    (
                        input.smooth_scroll_delta.y,
                        input.zoom_delta(),
                        input.pointer.hover_pos(),
                    )
                });
                if (zoom_delta - 1.0).abs() > f32::EPSILON {
                    let anchor_x = pointer.map_or(viewport_width * 0.5, |pos| pos.x - inner.left());
                    self.set_timeline_zoom(zoom * zoom_delta, max_zoom, viewport_width, anchor_x);
                } else if zoom > 1.0 && wheel_y != 0.0 {
                    self.timeline_scroll_x = (self.timeline_scroll_x - wheel_y).max(0.0);
                }
            }
            // Во время воспроизведения увеличенная шкала едет за точкой.
            if playing && !self.timeline_dragging && self.timeline_zoom > 1.0 {
                let content_width = viewport_width * self.timeline_zoom;
                let dot = (current_time / total).clamp(0.0, 1.0) as f32 * content_width;
                let relative = dot - self.timeline_scroll_x;
                if relative < 0.0 || relative > viewport_width * 0.95 {
                    self.timeline_scroll_x = (dot - viewport_width * 0.25).max(0.0);
                }
            }
        }

        ui.add_space(8.0);
        let button_height = 36.0;
        let cut_width = 82.0;
        let restore_width = 82.0;
        let pause_width = 56.0;
        let sound_width = 44.0;
        let row_spacing = ui.spacing().item_spacing.x;
        let row_width = cut_width + restore_width + pause_width + sound_width + row_spacing * 3.0;
        ui.horizontal(|ui| {
            ui.add_space(((ui.available_width() - row_width) * 0.5).max(0.0));
            let cut_button = egui::Button::new(
                RichText::new("Вырезать")
                    .size(11.0)
                    .color(INPUT_TEXT)
                    .strong(),
            )
            .fill(Color32::WHITE)
            .rounding(8.0)
            .min_size(Vec2::new(cut_width, button_height));
            if ui.add_enabled(total.is_some(), cut_button).clicked() {
                cut_clicked = true;
            }
            let restore_button = if restore_mode {
                egui::Button::new(
                    RichText::new("Вернуть")
                        .size(11.0)
                        .color(Color32::WHITE)
                        .strong(),
                )
                .fill(ACCENT)
                .stroke(Stroke::new(1.0_f32, ACCENT))
                .rounding(8.0)
                .min_size(Vec2::new(restore_width, button_height))
            } else {
                egui::Button::new(RichText::new("Вернуть").size(11.0).color(TEXT).strong())
                    .fill(PANEL_LIGHT)
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(55, 63, 78)))
                    .rounding(8.0)
                    .min_size(Vec2::new(restore_width, button_height))
            };
            if ui.add_enabled(!cuts.is_empty(), restore_button).clicked() {
                restore_clicked = true;
            }
            let pause_clicked_now = ui
                .add_enabled_ui(total.is_some(), |ui| {
                    draw_play_pause_button(ui, !playing, total.is_some())
                })
                .inner;
            if pause_clicked_now {
                pause_clicked = true;
            }
            let sound_clicked_now = ui
                .add_enabled_ui(total.is_some(), |ui| {
                    draw_sound_button(ui, sound_on, total.is_some())
                })
                .inner;
            if sound_clicked_now {
                sound_clicked = true;
            }
            // Масштаб шкалы: «−» «×N» «+» у правого края, как в видеоредакторах.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let zoom_button = |label: &str| {
                    egui::Button::new(RichText::new(label).size(18.0).color(TEXT).strong())
                        .fill(PANEL_LIGHT)
                        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(55, 63, 78)))
                        .rounding(8.0)
                        .min_size(Vec2::new(36.0, button_height))
                };
                if ui
                    .add_enabled(total.is_some() && zoom < max_zoom - 1e-3, zoom_button("+"))
                    .on_hover_text("Увеличить шкалу")
                    .clicked()
                {
                    zoom_in_clicked = true;
                }
                ui.label(
                    RichText::new(format_zoom(zoom))
                        .size(11.0)
                        .color(MUTED)
                        .strong(),
                );
                if ui
                    .add_enabled(total.is_some() && zoom > 1.0 + 1e-3, zoom_button("-"))
                    .on_hover_text("Уменьшить шкалу")
                    .clicked()
                {
                    zoom_out_clicked = true;
                }
            });
        });
        if zoom_in_clicked || zoom_out_clicked {
            let anchor_x = total.map_or(viewport_width * 0.5, |total| {
                let content_width = viewport_width * zoom;
                ((current_time / total).clamp(0.0, 1.0) as f32 * content_width
                    - self.timeline_scroll_x)
                    .clamp(0.0, viewport_width)
            });
            let new_zoom = timeline_zoom_step(zoom, max_zoom, zoom_in_clicked);
            self.set_timeline_zoom(new_zoom, max_zoom, viewport_width, anchor_x);
        }

        if drag_started {
            self.timeline_dragging = true;
            self.stop_preview_audio();
        }
        if drag_stopped {
            self.timeline_dragging = false;
            self.preview_last_tick = Instant::now();
        }
        if let Some(time) = scrub_target {
            self.set_preview_time(time, scrub_immediate);
        }
        if drag_stopped && self.preview_playing && self.pending_seek_target.is_none() {
            self.restart_preview_audio(self.preview_time_secs);
        }
        if let Some(index) = restore_index {
            self.restore_cut(index);
            if self.cuts.is_empty() {
                self.restore_mode = false;
            }
        }
        if restore_clicked {
            self.restore_mode = !self.restore_mode;
            if self.restore_mode {
                self.pending_cut_start = None;
                self.timeline_dragging = false;
                self.set_log_message(
                    "Выберите серый участок на шкале, чтобы вернуть его.".to_owned(),
                );
            } else {
                self.set_log_message("Возврат фрагментов отменён.".to_owned());
            }
        }
        if pause_clicked && total.is_some() {
            self.preview_playing = !self.preview_playing;
            self.preview_last_tick = Instant::now();
            self.preview_playhead
                .store(self.preview_time_secs.to_bits(), Ordering::Relaxed);
            if self.preview_playing {
                self.restart_preview_audio(self.preview_time_secs);
            } else {
                self.stop_preview_audio();
            }
        }
        if sound_clicked {
            self.preview_sound_on = !self.preview_sound_on;
            if self.preview_sound_on {
                if self.preview_playing && !self.timeline_dragging {
                    self.restart_preview_audio(self.preview_time_secs);
                }
            } else {
                self.stop_preview_audio();
            }
        }
        if cut_clicked {
            if let Some(total) = total {
                self.restore_mode = false;
                self.preview_playing = false;
                self.stop_preview_audio();
                self.preview_playhead
                    .store(self.preview_time_secs.to_bits(), Ordering::Relaxed);
                self.preview_last_tick = Instant::now();
                match self.pending_cut_start.take() {
                    None => {
                        let start = self.preview_time_secs.clamp(0.0, total);
                        self.pending_cut_start = Some(start);
                        self.set_log_message(
                            "Начало фрагмента отмечено. Переместите точку на шкале и нажмите «Вырезать» ещё раз."
                                .to_owned(),
                        );
                    }
                    Some(start) => {
                        let end = self.preview_time_secs.clamp(0.0, total);
                        match merge_new_cut(&self.cuts, start, end, total) {
                            Err(NewCutError::TooShort) => {
                                self.set_log_message(
                                    "Точка не сдвинулась: переместите её по шкале и нажмите «Вырезать» ещё раз."
                                        .to_owned(),
                                );
                            }
                            Err(NewCutError::AlreadyCut) => {
                                self.set_log_message(
                                    "Этот участок уже вырезан: переместите точку за пределы серой зоны."
                                        .to_owned(),
                                );
                            }
                            Ok((cut, replaced)) => {
                                let mut kept = self
                                    .cuts
                                    .iter()
                                    .enumerate()
                                    .filter(|(index, _)| !replaced.contains(index))
                                    .map(|(_, cut)| *cut)
                                    .collect::<Vec<_>>();
                                kept.push(cut);
                                kept.sort_by(|left, right| left.start.total_cmp(&right.start));
                                self.cuts = kept;
                                self.sync_current_video_settings();
                                self.set_log_message(format!(
                                    "Вырезан фрагмент {}–{}.",
                                    format_timecode(cut.start),
                                    format_timecode(cut.end)
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    /// Сбрасывает вырезанные фрагменты при смене исходного файла и отменяет
    /// незавершённый поиск заставки для прежнего ролика.
    fn reset_cuts_for_new_source(&mut self) {
        self.cuts.clear();
        self.pending_cut_start = None;
        self.restore_mode = false;
        self.timeline_dragging = false;
        self.cancel_intro_detection();
        self.sync_current_video_settings();
    }

    /// Перестаёт ждать результат поиска заставки: ответ прежнего запроса
    /// будет проигнорирован по номеру запроса.
    fn cancel_intro_detection(&mut self) {
        if self.intro_generating {
            self.intro_request_id = self.intro_request_id.wrapping_add(1);
            self.intro_generating = false;
        }
    }

    fn restore_cut(&mut self, index: usize) {
        if index >= self.cuts.len() {
            return;
        }
        let cut = self.cuts.remove(index);
        self.sync_current_video_settings();
        self.set_log_message(format!(
            "Фрагмент {}–{} восстановлен.",
            format_timecode(cut.start),
            format_timecode(cut.end)
        ));
    }

    /// Добавляет вырезанный интервал в настройки ролика. Возвращает false,
    /// если ролик не найден или точно такой же интервал уже вырезан.
    /// Пересекающиеся интервалы добавляются: при обработке они объединяются.
    fn push_cut_to_item(&mut self, item_id: u64, cut: CutRange) -> bool {
        let selected_id = self
            .queue
            .get(self.selected_video_index())
            .map(|item| item.id);
        let updated = {
            let Some(item) = self.queue.iter_mut().find(|item| item.id == item_id) else {
                return false;
            };
            if item
                .settings
                .cuts
                .iter()
                .any(|existing| cut_ranges_equal(*existing, cut))
            {
                return false;
            }
            item.settings.cuts.push(cut);
            item.settings
                .cuts
                .sort_by(|left, right| left.start.total_cmp(&right.start));
            item.settings.cuts.clone()
        };
        if selected_id == Some(item_id) {
            self.cuts = updated;
        }
        true
    }

    fn start_intro_detection(&mut self) {
        if self.intro_generating {
            self.set_log_message("Поиск заставки уже идёт — дождитесь окончания.".to_owned());
            return;
        }
        let Some(item_id) = self
            .queue
            .get(self.selected_video_index())
            .map(|item| item.id)
        else {
            return;
        };
        let video_path = self
            .queue
            .get(self.selected_video_index())
            .map(|item| item.path.trim().to_owned())
            .unwrap_or_default();
        if video_path.is_empty() || !Path::new(&video_path).is_file() {
            self.set_log_message("Сначала выберите существующий исходный видеофайл.".to_owned());
            return;
        }
        let cues = match self.current_subtitle_state() {
            Some(SubtitleState::Ready { cues, .. }) => cues.clone(),
            Some(SubtitleState::Loading) => {
                self.set_log_message("Дождитесь окончания загрузки субтитров.".to_owned());
                return;
            }
            _ => {
                self.set_log_message(
                    "Сначала загрузите субтитры в карточке «Медиафайлы».".to_owned(),
                );
                return;
            }
        };
        if cues.is_empty() {
            self.set_log_message("В субтитрах нет реплик для поиска заставки.".to_owned());
            return;
        }
        self.intro_request_id = self.intro_request_id.wrapping_add(1);
        let request_id = self.intro_request_id;
        self.intro_generating = true;
        let duration = self
            .video_duration_secs
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or(0.0);
        self.set_log_message(
            "Qwen3.5-9B ищет заставку и рекламу: проверяет субтитры и кадры…".to_owned(),
        );
        let tx = self.sender.clone();
        let repaint = self.egui_ctx.clone();
        thread::spawn(move || {
            let (result, warnings) =
                match run_qwen_intro_detection(&cues, Path::new(&video_path), duration) {
                    Ok((cuts, warnings)) => (Ok(cuts), warnings),
                    Err(error) => (Err(error), Vec::new()),
                };
            let _ = tx.send(WorkerMessage::IntroReady {
                request_id,
                item_id,
                result,
                warnings,
            });
            repaint.request_repaint();
        });
    }

    fn set_log_message(&mut self, message: impl Into<String>) {
        let message = message.into();
        self.log_message = compact_log_message(&message);
        if let Err(error) = append_app_log(&message) {
            self.log_message = compact_log_message(&format!("Ошибка записи app.log: {error}"));
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.stop_preview_video_stream();
        cleanup_app_temp_files();
    }
}

/// Настройки новой нарезки: все нулевые, отрезок — по её номеру.
fn new_part_settings(part_index: usize) -> PartSettings {
    let mut settings = PartSettings::default();
    settings.slot = part_index;
    for (run_index, run) in settings.zalipalki.runs.iter_mut().enumerate() {
        run.seed = zalipalki::run_seed(run.kind, part_index, run_index);
    }
    settings
}

/// Что убрано из очереди после успешной обработки.
#[derive(Debug, PartialEq)]
enum ProcessedRemoval {
    /// Убрана одна нарезка; у ролика осталось `remaining` нарезок. Выбрана
    /// та, что идёт следующей (или предыдущая, если убрана последняя).
    Part { item_index: usize, remaining: usize },
    /// Нарезок не было (или это была последняя): убран весь ролик. Если
    /// очередь опустела, в ней появляется один пустой ролик.
    Item { item_index: usize, removed_id: u64 },
}

/// Убирает из очереди обработанную нарезку `slot` ролика `item_id`. Остальные
/// нарезки сохраняют свои настройки и отрезки исходного видео.
fn remove_processed(
    queue: &mut Vec<QueueItem>,
    item_id: u64,
    slot: usize,
) -> Option<ProcessedRemoval> {
    let item_index = queue.iter().position(|item| item.id == item_id)?;
    let parts = queue[item_index].settings.parts.clamp(1, MAX_PARTS);
    if parts > 1 {
        let item = &mut queue[item_index];
        let settings = &mut item.settings;
        let position = settings
            .part_settings
            .iter()
            .position(|part| part.slot == slot)
            .unwrap_or(settings.selected_part.min(parts - 1));
        if position < settings.part_settings.len() {
            let removed = settings.part_settings.remove(position);
            remove_generated_preview(&removed.publication.preview);
        }
        settings.part_settings.truncate(parts - 1);
        settings.parts = parts - 1;
        settings.selected_part = position.min(settings.parts - 1);
        item.status = QueueStatus::Idle;
        Some(ProcessedRemoval::Part {
            item_index,
            remaining: parts - 1,
        })
    } else {
        let removed = queue.remove(item_index);
        for part in &removed.settings.part_settings {
            remove_generated_preview(&part.publication.preview);
        }
        if queue.is_empty() {
            queue.push(QueueItem::default());
        }
        Some(ProcessedRemoval::Item {
            item_index,
            removed_id: removed.id,
        })
    }
}

/// Начало и длительность отрезка `slot` из `total_slots` равных отрезков
/// видео длиной `total` секунд. Последний отрезок забирает остаток.
fn segment_range(total: f64, slot: usize, total_slots: usize) -> (f64, f64) {
    let count = total_slots.max(1);
    let slot = slot.min(count - 1);
    let segment = total / count as f64;
    let start = slot as f64 * segment;
    if slot + 1 >= count {
        (start, (total - start).max(0.0))
    } else {
        (start, segment)
    }
}

impl CutRange {
    /// Обрезает границы по длительности исходника; слишком короткие
    /// (меньше 0,05 с) фрагменты не считаются вырезанными.
    fn normalized(self, total: f64) -> Option<Self> {
        let total = total.max(0.0);
        let start = self.start.clamp(0.0, total);
        let end = self.end.clamp(0.0, total);
        (end - start > 0.05).then_some(Self { start, end })
    }
}

/// Причина, по которой новый вырезаемый интервал нельзя добавить на шкалу.
#[derive(Debug, PartialEq)]
enum NewCutError {
    /// Точка не сдвинулась или интервал получился слишком коротким.
    TooShort,
    /// Весь интервал уже входит в существующий серый участок.
    AlreadyCut,
}

/// Объединяет новый вырезаемый интервал с уже вырезанными участками:
/// пересекающиеся или соприкасающиеся с ним серые участки сливаются в один
/// общий отрезок (всё пространство между ними становится серым). Возвращает
/// итоговый серый отрезок и индексы существующих участков, которые он заменяет.
fn merge_new_cut(
    existing: &[CutRange],
    start: f64,
    end: f64,
    total: f64,
) -> Result<(CutRange, Vec<usize>), NewCutError> {
    let raw = CutRange {
        start: start.min(end),
        end: start.max(end),
    }
    .normalized(total)
    .ok_or(NewCutError::TooShort)?;
    // Интервал целиком внутри одного серого участка ничего не меняет.
    if existing
        .iter()
        .filter_map(|cut| cut.normalized(total))
        .any(|cut| cut.start <= raw.start + 1e-6 && raw.end <= cut.end + 1e-6)
    {
        return Err(NewCutError::AlreadyCut);
    }
    let mut merged = raw;
    let mut replaced = Vec::new();
    let mut changed = true;
    while changed {
        changed = false;
        for (index, cut) in existing.iter().enumerate() {
            if replaced.contains(&index) {
                continue;
            }
            let Some(cut) = cut.normalized(total) else {
                continue;
            };
            if cut.start <= merged.end + 1e-6 && cut.end >= merged.start - 1e-6 {
                merged.start = merged.start.min(cut.start);
                merged.end = merged.end.max(cut.end);
                replaced.push(index);
                changed = true;
            }
        }
    }
    replaced.sort_unstable();
    Ok((merged, replaced))
}

/// Длительность шкалы с учётом скорости воспроизведения: весь исходник,
/// ускоренный в `speed` раз.
fn timeline_duration(total: f64, speed: f64) -> f64 {
    total.max(0.0) / speed.max(0.01)
}

/// Шаг засечек под шкалой: не больше шести-семи отметок на шкале.
fn timeline_tick_step(duration: f64) -> f64 {
    const STEPS: [f64; 15] = [
        1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1200.0, 1800.0, 3600.0, 7200.0,
        14400.0,
    ];
    let duration = duration.max(0.0);
    for step in STEPS {
        if duration / step <= 6.0 {
            return step;
        }
    }
    (duration / 6.0).ceil().max(1.0)
}

/// Переводит время исходника в координату X на шкале.
fn timeline_time_to_x(source_time: f64, total: f64, left: f32, right: f32) -> f32 {
    let fraction = if total > 0.0 {
        (source_time / total).clamp(0.0, 1.0)
    } else {
        0.0
    };
    left + (right - left) * fraction as f32
}

/// Предельный масштаб шкалы: при нём на видимой части остаётся не меньше
/// `TIMELINE_MIN_VISIBLE_SECS` секунд, но не больше `TIMELINE_MAX_ZOOM` раз.
fn timeline_max_zoom(span: f64) -> f32 {
    (span / TIMELINE_MIN_VISIBLE_SECS).clamp(1.0, TIMELINE_MAX_ZOOM) as f32
}

/// Следующий масштаб при нажатии «+» (вдвое больше) или «−» (вдвое меньше).
fn timeline_zoom_step(zoom: f32, max_zoom: f32, zoom_in: bool) -> f32 {
    let next = if zoom_in { zoom * 2.0 } else { zoom / 2.0 };
    let next = next.clamp(1.0, max_zoom.max(1.0));
    if next < 1.01 {
        1.0
    } else {
        next
    }
}

/// Новая прокрутка увеличенной шкалы: точка под `anchor_x` (отступ от левого
/// края видимой части) остаётся на месте при смене масштаба.
fn timeline_zoom_scroll(
    old_zoom: f32,
    new_zoom: f32,
    old_scroll: f32,
    viewport_width: f32,
    anchor_x: f32,
) -> f32 {
    let old_content = (viewport_width * old_zoom).max(1.0);
    let new_content = viewport_width * new_zoom;
    let anchor_fraction = ((old_scroll + anchor_x) / old_content).clamp(0.0, 1.0);
    (anchor_fraction * new_content - anchor_x).clamp(0.0, (new_content - viewport_width).max(0.0))
}

fn format_zoom(zoom: f32) -> String {
    if (zoom - zoom.round()).abs() < 0.05 {
        format!("×{}", zoom.round() as u32)
    } else {
        format!("×{zoom:.1}")
    }
}

/// Переводит координату X на шкале во время исходника.
fn timeline_x_to_time(x: f32, total: f64, left: f32, right: f32) -> f64 {
    if right <= left || total <= 0.0 {
        return 0.0;
    }
    let fraction = ((x - left) / (right - left)).clamp(0.0, 1.0) as f64;
    fraction * total
}

/// Совпадают ли два вырезанных интервала (с точностью до миллисекунды).
fn cut_ranges_equal(left: CutRange, right: CutRange) -> bool {
    (left.start - right.start).abs() < 1e-3 && (left.end - right.end).abs() < 1e-3
}

/// Оставшиеся после вырезания непрерывные интервалы исходника.
fn kept_ranges(total: f64, cuts: &[CutRange]) -> Vec<(f64, f64)> {
    let total = total.max(0.0);
    let mut removed: Vec<(f64, f64)> = cuts
        .iter()
        .filter_map(|cut| cut.normalized(total))
        .map(|cut| (cut.start, cut.end))
        .collect();
    removed.sort_by(|left, right| left.0.total_cmp(&right.0));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (start, end) in removed {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 + 1e-9 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    let mut kept = Vec::new();
    let mut cursor = 0.0;
    for (start, end) in merged {
        if start > cursor + 1e-9 {
            kept.push((cursor, start));
        }
        cursor = cursor.max(end);
    }
    if cursor < total - 1e-9 {
        kept.push((cursor, total));
    }
    kept
}

/// Длительность ролика после удаления вырезанных фрагментов.
fn effective_duration(total: f64, cuts: &[CutRange]) -> f64 {
    kept_ranges(total, cuts)
        .iter()
        .map(|(start, end)| (end - start).max(0.0))
        .sum()
}

/// Переводит время на шкале без вырезанных фрагментов во время исходника.
fn effective_to_source_time(total: f64, cuts: &[CutRange], time: f64) -> f64 {
    let mut remaining = time.max(0.0);
    for (start, end) in kept_ranges(total, cuts) {
        let length = end - start;
        if remaining <= length + 1e-9 {
            return start + remaining.min(length);
        }
        remaining -= length;
    }
    total
}

/// Переносит реплики субтитров на шкалу без вырезанных фрагментов:
/// реплики внутри вырезанного участка отбрасываются, остальные сдвигаются.
fn map_cues_through_cuts(cues: &[SubtitleCue], cuts: &[CutRange], total: f64) -> Vec<SubtitleCue> {
    if cuts.is_empty() || total <= 0.0 {
        return cues.to_vec();
    }
    let mut mapped = Vec::new();
    let mut effective_offset = 0.0;
    for (kept_start, kept_end) in kept_ranges(total, cuts) {
        for cue in cues {
            let start = cue.start.max(kept_start);
            let end = cue.end.min(kept_end);
            if end > start + 1e-9 {
                mapped.push(SubtitleCue {
                    start: effective_offset + (start - kept_start),
                    end: effective_offset + (end - kept_start),
                    text: cue.text.clone(),
                });
            }
        }
        effective_offset += kept_end - kept_start;
    }
    mapped.sort_by(|left, right| left.start.total_cmp(&right.start));
    mapped
}

/// Время в формате «м:сс» или «ч:мм:сс».
fn format_timecode(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

/// Разбирает время из «секунд», «мм:сс» или «ч:мм:сс».
#[allow(dead_code)]
fn parse_timecode(value: &str) -> Option<f64> {
    let value = value.trim().replace(',', ".");
    if value.is_empty() {
        return None;
    }
    let parts: Vec<&str> = value.split(':').collect();
    let numbers: Vec<f64> = parts
        .iter()
        .map(|part| part.trim().parse::<f64>().ok())
        .collect::<Option<Vec<_>>>()?;
    let seconds = match numbers.as_slice() {
        [seconds] => *seconds,
        [minutes, seconds] => minutes * 60.0 + seconds,
        [hours, minutes, seconds] => hours * 3600.0 + minutes * 60.0 + seconds,
        _ => return None,
    };
    (seconds.is_finite() && seconds >= 0.0).then_some(seconds)
}

/// Не даёт ввести в поле времени значение больше длительности видео:
/// если введённое время превышает её, поле заменяется длительностью ролика.
#[allow(dead_code)]
fn clamp_timecode_input(text: &mut String, total: f64) {
    if total <= 0.0 || !total.is_finite() {
        return;
    }
    if let Some(value) = parse_timecode(text) {
        if value > total + 1e-9 {
            *text = format_timecode(total);
        }
    }
}

fn plan_zalipalka_runs(duration: f64, runs: &[ZalipalkaRun]) -> Vec<(f64, f64)> {
    let duration = duration.max(0.01);
    let mut plan = Vec::new();
    let mut consumed = 0.0;
    while consumed < duration - 1e-6 {
        let index = plan.len();
        let remaining = duration - consumed;
        let length = if index + 1 == MAX_ZALIPALKA_RUNS {
            remaining
        } else {
            runs.get(index)
                .or_else(|| runs.last())
                .map(|run| run.params.restart_secs.max(30) as f64)
                .unwrap_or(60.0)
                .min(remaining)
        };
        plan.push((consumed, length));
        consumed += length;
    }
    plan
}

/// Настройки выбранной нарезки ролика.
fn active_part(settings: &VideoSettings) -> Option<&PartSettings> {
    let parts = settings.parts.clamp(1, MAX_PARTS);
    let index = settings.selected_part.min(parts.saturating_sub(1));
    settings
        .part_settings
        .get(index)
        .or_else(|| settings.part_settings.last())
}

/// Проверяет публикацию выбранной нарезки: если публикация включена, но
/// ни одна площадка не выбрана, возвращает текст ошибки.
fn video_publication_error(settings: &VideoSettings) -> Option<&'static str> {
    active_part(settings).and_then(|part| part.publication.platform_account_error())
}

/// Готова ли выбранная нарезка к публикации.
fn video_publishes(settings: &VideoSettings) -> bool {
    active_part(settings)
        .map(|part| {
            !part.publication.targets().is_empty()
                || !part.publication.telegram_targets().is_empty()
        })
        .unwrap_or(false)
}

/// Номер настраиваемого ролика (нумерация с единицы) и общее число
/// роликов в очереди.
fn queue_progress(queue: &[QueueItem], selected: usize) -> (usize, usize) {
    let total = queue.len().max(1);
    let current = (selected + 1).clamp(1, total);
    (current, total)
}

/// Собирает задание обработки из одного ролика очереди. Настройки берутся
/// только из этого ролика, поэтому у каждого видео они свои. Субтитры уже
/// загружены/извлечены один раз при выборе источника в карточке «Медиафайлы».
fn queue_job(item: &QueueItem, subtitle_cues: &[SubtitleCue]) -> JobConfig {
    let parts = item.settings.parts.clamp(1, MAX_PARTS);
    let selected_part = item.settings.selected_part.min(parts - 1);
    let part_settings: Vec<PartSettings> = (0..parts)
        .map(|index| {
            item.settings
                .part_settings
                .get(index)
                .or_else(|| item.settings.part_settings.last())
                .cloned()
                .unwrap_or_default()
        })
        .map(|settings| PartSettings {
            header: settings.header.trim().to_owned(),
            footer: settings.footer.trim().to_owned(),
            center: settings.center.trim().to_owned(),
            ..settings
        })
        .collect();
    let publish: Vec<PartPublishPlan> = part_settings
        .iter()
        .map(|settings| PartPublishPlan {
            targets: settings.publication.targets(),
            telegram: settings.publication.telegram_targets(),
        })
        .collect();
    let has_publish = publish
        .get(selected_part)
        .map(|plan| !plan.targets.is_empty() || !plan.telegram.is_empty())
        .unwrap_or(false);
    // Баннер и папка экспорта у каждой нарезки свои.
    let selected = &part_settings[selected_part];
    let banner = selected.banner_path.trim();
    let folder = selected.output_folder.trim();
    let max_slot = part_settings
        .iter()
        .map(|part| part.slot)
        .max()
        .unwrap_or(0);
    let segments_total = item.settings.segments_total.max(parts).max(max_slot + 1);
    let temp_output = folder.is_empty() && has_publish;
    let output = if temp_output {
        // У каждого задания своя временная папка, чтобы ролики с одинаковым
        // именем из разных видео не перезаписывали друг друга.
        let sequence = PUBLISH_JOB_SEQ.fetch_add(1, Ordering::Relaxed);
        publish_temp_root().join(format!("job-{}-{sequence}", std::process::id()))
    } else {
        PathBuf::from(folder)
    };
    JobConfig {
        input: PathBuf::from(item.path.trim()),
        banner: optional_path(banner),
        output,
        parts,
        selected_part,
        segments_total,
        cuts: item.settings.cuts.clone(),
        part_settings,
        subtitle_cues: subtitle_cues.to_vec(),
        publish,
        temp_output,
    }
}

fn optional_path(value: &str) -> Option<PathBuf> {
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(PathBuf::from(value))
    }
}

/// Что не так с аккаунтом Telegram в поле площадки.
#[derive(Clone, Copy, Debug, PartialEq)]
enum TelegramAccountProblem {
    Missing,
    Invalid,
}

fn telegram_account_problem(value: &str) -> Option<TelegramAccountProblem> {
    let value = value.trim();
    if value.is_empty() {
        return Some(TelegramAccountProblem::Missing);
    }
    if telegram_chat_id(value).is_some() {
        None
    } else {
        Some(TelegramAccountProblem::Invalid)
    }
}

/// Приводит аккаунт Telegram к виду, который принимает Bot API: числовой ID
/// (в том числе отрицательный для групп и каналов) оставляем как есть, а
/// username получает ведущий `@`. Некорректное значение — `None`.
fn telegram_chat_id(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let numeric = value
        .strip_prefix('-')
        .unwrap_or(value)
        .chars()
        .all(|character| character.is_ascii_digit());
    if numeric && value != "-" {
        return Some(value.to_owned());
    }
    let username = value.strip_prefix('@').unwrap_or(value);
    if username.is_empty()
        || !username
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return None;
    }
    Some(format!("@{username}"))
}

/// Выбирает превью для встраивания в итоговый ролик: одно общее превью
/// нарезки для TikTok и YouTube Shorts.
fn selected_preview_path(publication: &PublicationSettings) -> Option<PathBuf> {
    let path = publication.preview.trim();
    if path.is_empty() {
        return None;
    }
    let path = PathBuf::from(path);
    path.is_file().then_some(path)
}

/// Ключевые слова для генерации текста превью: сначала берём отдельное
/// поле «Ключевые слова» под текстом превью, а если оно пустое — первую
/// включённую площадку (TikTok, затем YouTube Shorts) с заполненными
/// ключевыми словами, затем первые заполненные ключевые слова площадки.
/// Пустой результат допустим: Qwen сгенерирует текст по одним субтитрам.
fn preview_text_keywords(publication: &PublicationSettings) -> Option<String> {
    let own = publication.preview_keywords.trim();
    if !own.is_empty() {
        return Some(own.to_owned());
    }
    for platform in [&publication.tiktok, &publication.youtube] {
        if !platform.enabled {
            continue;
        }
        let keywords = platform.keywords.trim();
        if !keywords.is_empty() {
            return Some(keywords.to_owned());
        }
    }
    for platform in [&publication.tiktok, &publication.youtube] {
        let keywords = platform.keywords.trim();
        if !keywords.is_empty() {
            return Some(keywords.to_owned());
        }
    }
    None
}

/// Ограничивает текст для превью до 2 слов для отправки в Gemini или записи
/// ответа Qwen.
fn limit_preview_text_words(text: &str) -> String {
    text.split_whitespace()
        .take(PREVIEW_TEXT_WORD_LIMIT)
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(|c| matches!(c, ',' | ';' | ':' | '—' | '-' | '–'))
        .trim()
        .to_owned()
}

/// Ограничивает текст в поле ввода «Текст для превью» до 2 слов, сохраняя
/// пробел после первого слова, чтобы пользователь мог набрать второе.
fn clamp_preview_text_input(text: &mut String) {
    let mut words = 0usize;
    let mut in_word = false;
    let mut cutoff = None;
    for (idx, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if in_word {
                in_word = false;
                if words >= PREVIEW_TEXT_WORD_LIMIT {
                    cutoff = Some(idx);
                    break;
                }
            }
        } else if !in_word {
            in_word = true;
            words += 1;
        }
    }
    if let Some(end) = cutoff {
        text.truncate(end);
    }
}

/// Надпись для превью из поля «Текст для превью». Если она пустая,
/// догенерировать превью нельзя.
fn gemini_preview_text(publication: &PublicationSettings) -> Option<String> {
    let text = limit_preview_text_words(&publication.preview_text);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// Выбранный аккаунт Gemini: для догенерации превью используется ровно один
/// аккаунт, а без отмеченного аккаунта кнопка недоступна.
fn selected_gemini_account(publication: &PublicationSettings) -> Option<&PublishAccount> {
    if !publication.gemini.enabled {
        return None;
    }
    publication.gemini.accounts.first()
}

/// Готова ли догенерация превью через Gemini: нужно готовое превью, непустой
/// текст для превью и выбранный аккаунт Gemini.
fn gemini_preview_regeneration_ready(publication: &PublicationSettings) -> bool {
    selected_preview_path(publication).is_some()
        && gemini_preview_text(publication).is_some()
        && selected_gemini_account(publication).is_some()
}

/// Запрос к Gemini: просит красивое превью на основе прикреплённой картинки
/// и добавляет в него текст из поля «Текст для превью».
fn gemini_preview_prompt(description: &str) -> String {
    let text = limit_preview_text_words(description);
    format!(
        "Сгенерируй красивое превью для этого видео на основе прикреплённого изображения и верни готовую картинку. Добавь на превью текст: {text}"
    )
}

/// Сгенерированные превью храним отдельно от пользовательских файлов, во
/// временной папке приложения; имена уникальные, чтобы не перезаписывать старые.
fn previews_directory() -> PathBuf {
    app_temp_root().join("previews")
}

/// Удаляет сгенерированный приложением файл превью; пользовательские файлы
/// не трогает.
fn remove_generated_preview(preview: &str) {
    let path = PathBuf::from(preview.trim());
    if path.is_file() && path.starts_with(previews_directory()) {
        let _ = fs::remove_file(path);
    }
}

/// Корень проекта (папка с Cargo.toml), а у собранного приложения без
/// исходников — папка рядом с исполняемым файлом.
pub(crate) fn project_root_directory() -> PathBuf {
    let mut base = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    if let Some(project) = base
        .ancestors()
        .find(|path| path.join("Cargo.toml").is_file())
        .map(Path::to_path_buf)
    {
        base = project;
    }
    base
}

/// Папка для временных результатов публикации: внутри общей временной
/// папки приложения и удаляется после операции или при закрытии приложения.
fn publish_temp_root() -> PathBuf {
    app_temp_root().join("publish")
}

/// Общая временная папка приложения: `<папка приложения>/temp`. Все
/// временные файлы создаются только здесь и удаляются после операции или
/// при закрытии приложения.
fn app_temp_root() -> PathBuf {
    project_root_directory().join("temp")
}

/// Удаляет всю временную папку приложения (при закрытии приложения или
/// очистке оставшихся после сбоя файлов при запуске).
fn cleanup_app_temp_files() {
    let _ = fs::remove_dir_all(app_temp_root());
}

/// Временная подпапка одной операции внутри папки приложения; при выходе из
/// области видимости удаляется вместе со всем содержимым.
struct TempWorkspace {
    path: PathBuf,
}

impl TempWorkspace {
    fn create(prefix: &str) -> Result<Self, String> {
        let root = app_temp_root();
        fs::create_dir_all(&root)
            .map_err(|error| format!("Не удалось создать временную папку: {error}"))?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let seq = WORKSPACE_JOB_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!("{prefix}-{}-{stamp}-{seq}", std::process::id()));
        fs::create_dir_all(&path)
            .map_err(|error| format!("Не удалось создать временную папку: {error}"))?;
        Ok(Self { path })
    }
}

impl std::ops::Deref for TempWorkspace {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn accounts_json_directory() -> PathBuf {
    project_root_directory().join("json")
}

/// Json-список аккаунтов площадки: `json/tiktok_accounts.json`,
/// `json/youtube_accounts.json` или `json/gemini.json`.
fn accounts_list_path(platform: AccountPlatform) -> PathBuf {
    if platform == AccountPlatform::Gemini {
        accounts_json_directory().join("gemini.json")
    } else {
        accounts_json_directory().join(format!("{}_accounts.json", platform.key()))
    }
}

/// Папка с копиями файлов cookies добавленных аккаунтов площадки.
fn accounts_cookies_directory(platform: AccountPlatform) -> PathBuf {
    accounts_json_directory()
        .join("accounts")
        .join(platform.key())
}

fn account_name_from_path(path: &Path) -> String {
    // Путь может быть записан с «\\» или «/» независимо от ОС, поэтому берём
    // последнюю часть по обоим разделителям.
    let text = path.to_str().unwrap_or("");
    let file_name = text.rsplit(['/', '\\']).next().unwrap_or("");
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .trim();
    if stem.is_empty() {
        "Аккаунт".to_owned()
    } else {
        stem.to_owned()
    }
}

/// Определяет площадку по файлу cookies: TikTok, YouTube или Gemini.
/// У YouTube и Gemini общие Google-cookies, поэтому Gemini узнаём по домену
/// `gemini.google.com` или слову `gemini` в имени файла, YouTube — по
/// `youtube.com` или слову `youtube` в имени; файл только с `google.com`
/// без подсказок в имени считаем Gemini.
fn detect_cookies_platform(content: &str, source: Option<&Path>) -> Option<AccountPlatform> {
    let lower = content.to_lowercase();
    let source_name = source
        .and_then(|path| path.file_name())
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_lowercase();
    let tiktok = lower.matches("tiktok.com").count();
    let google = lower.matches("google.com").count();
    let youtube_domain = lower.matches("youtube.com").count();
    let gemini_domain = lower.matches("gemini.google.com").count() > 0;
    let named_gemini = source_name.contains("gemini");
    let named_youtube = source_name.contains("youtube")
        || source_name.contains("yutube")
        || source_name
            .split(|ch: char| !ch.is_alphanumeric())
            .any(|part| part == "yt");
    if tiktok == 0 {
        if gemini_domain || (named_gemini && (google > 0 || youtube_domain > 0)) {
            return Some(AccountPlatform::Gemini);
        }
        if named_youtube && (google > 0 || youtube_domain > 0) {
            return Some(AccountPlatform::YouTube);
        }
        if google > 0 && youtube_domain == 0 {
            return Some(AccountPlatform::Gemini);
        }
    }
    let youtube = youtube_domain + google;
    match (tiktok > 0, youtube > 0) {
        (true, false) => Some(AccountPlatform::TikTok),
        (false, true) => Some(AccountPlatform::YouTube),
        (true, true) => Some(if tiktok >= youtube {
            AccountPlatform::TikTok
        } else {
            AccountPlatform::YouTube
        }),
        (false, false) => None,
    }
}

/// Разбирает json-список аккаунтов площадки. Поддерживаются объекты
/// `{"id", "name", "cookies"}` (или `cookies_path` / `path`) и просто строки
/// с путём к файлу cookies, чтобы список можно было вести вручную.
fn parse_publish_accounts(json: &str) -> Vec<PublishAccount> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut accounts: Vec<PublishAccount> = Vec::new();
    for item in items {
        let account = match item {
            serde_json::Value::String(path) => {
                let cookies = path.trim();
                if cookies.is_empty() {
                    continue;
                }
                PublishAccount {
                    id: cookies.to_owned(),
                    name: account_name_from_path(Path::new(cookies)),
                    cookies: cookies.to_owned(),
                }
            }
            serde_json::Value::Object(map) => {
                let cookies = map
                    .get("cookies")
                    .or_else(|| map.get("cookies_path"))
                    .or_else(|| map.get("path"))
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if cookies.is_empty() {
                    continue;
                }
                let id = map
                    .get("id")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or(cookies)
                    .to_owned();
                let name = map
                    .get("name")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| account_name_from_path(Path::new(cookies)));
                PublishAccount {
                    id,
                    name,
                    cookies: cookies.to_owned(),
                }
            }
            _ => continue,
        };
        if accounts
            .iter()
            .any(|existing| existing.id == account.id || existing.cookies == account.cookies)
        {
            continue;
        }
        accounts.push(account);
    }
    accounts
}

/// Меняет имя аккаунта в списке площадки. Пустое имя и имя, уже занятое
/// другим аккаунтом, отклоняются. Возвращает прежнее имя, если оно изменилось.
fn rename_publish_account_in_list(
    accounts: &mut [PublishAccount],
    id: &str,
    new_name: &str,
) -> Result<Option<String>, String> {
    let new_name = new_name.trim();
    if new_name.is_empty() {
        return Err("Имя аккаунта не может быть пустым.".to_owned());
    }
    let Some(position) = accounts.iter().position(|account| account.id == id) else {
        return Ok(None);
    };
    if accounts
        .iter()
        .any(|account| account.id != id && account.name == new_name)
    {
        return Err(format!("Аккаунт с именем «{new_name}» уже есть."));
    }
    let old_name = accounts[position].name.clone();
    if old_name == new_name {
        return Ok(None);
    }
    accounts[position].name = new_name.to_owned();
    Ok(Some(old_name))
}

fn load_publish_accounts(platform: AccountPlatform) -> Vec<PublishAccount> {
    let path = accounts_list_path(platform);
    let Ok(text) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    parse_publish_accounts(&text)
}

fn save_publish_accounts(
    platform: AccountPlatform,
    accounts: &[PublishAccount],
) -> Result<(), String> {
    let path = accounts_list_path(platform);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Не удалось создать папку {}: {error}", parent.display()))?;
    }
    let entries: Vec<String> = accounts
        .iter()
        .map(|account| {
            format!(
                "  {{\"id\": {}, \"name\": {}, \"cookies\": {}}}",
                json_string(&account.id),
                json_string(&account.name),
                json_string(&account.cookies)
            )
        })
        .collect();
    let body = if entries.is_empty() {
        "[]\n".to_owned()
    } else {
        format!("[\n{}\n]\n", entries.join(",\n"))
    };
    fs::write(&path, body)
        .map_err(|error| format!("Не удалось сохранить {}: {error}", path.display()))
}

/// Отдельная папка данных браузера для каждого аккаунта площадки внутри
/// папки приложения, чтобы сессии разных аккаунтов при публикации по очереди
/// не смешивались.
fn account_data_directory(platform: AccountPlatform, account_id: &str) -> Option<PathBuf> {
    let account_id = account_id.trim();
    if account_id.is_empty() {
        return None;
    }
    let safe: String = account_id
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '_'
            }
        })
        .collect();
    Some(
        project_root_directory()
            .join("data")
            .join("accounts")
            .join(platform.key())
            .join(safe),
    )
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker(ctx);
        self.advance_preview_playback(ctx);
        self.check_preview_timeout();
        self.poll_zalipalka_gifs(ctx);
        self.update_zalipalka(ctx);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(BG)
                    .inner_margin(egui::Margin::symmetric(32.0, 18.0)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport| {
                        self.draw_main(
                            ui,
                            viewport.size(),
                            viewport.min.to_vec2(),
                            ui.clip_rect().min,
                        );
                    });
            });
        self.draw_timeline_overlay(ctx);
        // Во время фоновой генерации превью продолжаем перерисовываться: без
        // этого готовое превью и строки журнала появятся на экране только
        // после следующего события ввода, например движения мыши.
        if self.running
            || self.preview_loading
            || self.preview_generating
            || self.intro_generating
            || self.description_generating.is_some()
            || (self.preview_playing
                && self.video_duration_secs.is_some()
                && self.selected_source_file_exists())
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if self
            .subtitle_states
            .values()
            .flat_map(|states| states.values())
            .any(SubtitleState::is_loading)
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if self.current_part().zalipalki.enabled && !self.zalipalka_paused {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
        if self
            .zalipalka_gifs
            .iter()
            .any(|gif| gif.hover_started.is_some())
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
        if self.zalipalka_gifs.iter().any(|gif| gif.frames.is_none()) {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        cleanup_app_temp_files();
    }
}

fn set_theme(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "Rubik".to_owned(),
        egui::FontData::from_static(include_bytes!("../assets/Rubik.ttf")).tweak(egui::FontTweak {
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
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))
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

fn append_app_log(message: &str) -> Result<(), String> {
    let logger = APP_LOGGER.get_or_init(|| Mutex::new(None));
    let mut logger = logger
        .lock()
        .map_err(|_| "не удалось получить доступ к журналу приложения".to_owned())?;
    if logger.is_none() {
        let app_dir = project_root_directory();
        let _ = fs::create_dir_all(&app_dir);
        let path = app_dir.join("app.log");
        let line_count = match fs::File::open(&path) {
            Ok(file) => {
                let mut count = 0;
                for line in BufReader::new(file).lines() {
                    line.map_err(|error| {
                        format!("не удалось прочитать {}: {error}", path.display())
                    })?;
                    count += 1;
                }
                count
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => {
                return Err(format!("не удалось открыть {}: {error}", path.display()));
            }
        };
        *logger = Some(AppLogger { path, line_count });
    }

    let logger = logger
        .as_mut()
        .ok_or_else(|| "журнал приложения не инициализирован".to_owned())?;
    if logger.line_count >= MAX_LOG_LINES {
        let contents = fs::read_to_string(&logger.path)
            .map_err(|error| format!("не удалось прочитать {}: {error}", logger.path.display()))?;
        let retained = retain_recent_log_lines(&contents, LOG_KEEP_LINES);
        fs::write(&logger.path, &retained)
            .map_err(|error| format!("не удалось обновить {}: {error}", logger.path.display()))?;
        logger.line_count = retained.lines().count();
    }

    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let flattened = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&logger.path)
        .map_err(|error| format!("не удалось записать {}: {error}", logger.path.display()))?;
    writeln!(
        file,
        "[{}.{:03}] {flattened}",
        timestamp.as_secs(),
        timestamp.subsec_millis()
    )
    .map_err(|error| format!("не удалось записать {}: {error}", logger.path.display()))?;
    logger.line_count += 1;
    Ok(())
}

fn retain_recent_log_lines(contents: &str, max_lines: usize) -> String {
    let lines = contents.lines().collect::<Vec<_>>();
    let first_line = lines.len().saturating_sub(max_lines);
    let mut retained = lines[first_line..].join("\n");
    if !retained.is_empty() {
        retained.push('\n');
    }
    retained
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

/// Кнопка «пуск/пауза» в стиле видеоплеера: скруглённый прямоугольник
/// с белой иконкой. Возвращает true, если по ней кликнули.
fn draw_play_pause_button(ui: &mut egui::Ui, paused: bool, enabled: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(56.0, 36.0), egui::Sense::click());
    let fill = if !enabled {
        PANEL_LIGHT
    } else if response.hovered() {
        Color32::from_rgb(138, 118, 255)
    } else {
        ACCENT
    };
    let icon_color = if enabled {
        Color32::WHITE
    } else {
        Color32::from_rgb(120, 126, 140)
    };
    ui.painter().rect_filled(rect, 9.0, fill);
    let center = rect.center();
    if paused {
        let points = vec![
            egui::pos2(center.x - 5.0, center.y - 8.5),
            egui::pos2(center.x - 5.0, center.y + 8.5),
            egui::pos2(center.x + 9.0, center.y),
        ];
        ui.painter().add(egui::Shape::convex_polygon(
            points,
            icon_color,
            Stroke::NONE,
        ));
    } else {
        let bar = Vec2::new(5.0, 17.0);
        let gap = 4.0;
        let left = center.x - bar.x - gap * 0.5;
        let top = center.y - bar.y * 0.5;
        for offset in [0.0, bar.x + gap] {
            ui.painter().rect_filled(
                egui::Rect::from_min_size(egui::pos2(left + offset, top), bar),
                1.5,
                icon_color,
            );
        }
    }
    let response = response.on_hover_cursor(if enabled {
        egui::CursorIcon::PointingHand
    } else {
        egui::CursorIcon::Default
    });
    enabled && response.clicked()
}

/// Фильтр `atempo` для ffplay под скорость предпросмотра (1–5×). `atempo`
/// принимает не больше 2× за один фильтр, поэтому большие скорости собираются
/// цепочкой. Для обычной скорости фильтр не нужен.
fn audio_tempo_filter(speed: f64) -> Option<String> {
    let mut remaining = speed.clamp(1.0, 5.0);
    if (remaining - 1.0).abs() < 0.001 {
        return None;
    }
    let mut filters = Vec::new();
    while remaining > 2.0 + 1e-9 {
        filters.push("atempo=2.0".to_owned());
        remaining /= 2.0;
    }
    if (remaining - 1.0).abs() > 0.001 {
        filters.push(format!("atempo={remaining:.4}"));
    }
    (!filters.is_empty()).then(|| filters.join(","))
}

/// Кнопка звука рядом с паузой: динамик с волнами или перечёркнутый динамик.
/// Возвращает true, если по ней кликнули.
fn draw_sound_button(ui: &mut egui::Ui, sound_on: bool, enabled: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(44.0, 36.0), egui::Sense::click());
    let fill = if !enabled {
        PANEL_LIGHT
    } else if response.hovered() {
        Color32::from_rgb(138, 118, 255)
    } else {
        ACCENT
    };
    let icon_color = if enabled {
        Color32::WHITE
    } else {
        Color32::from_rgb(120, 126, 140)
    };
    ui.painter().rect_filled(rect, 9.0, fill);
    let center = rect.center();
    let body = egui::Rect::from_min_size(
        egui::pos2(center.x - 11.0, center.y - 3.0),
        Vec2::new(4.5, 6.0),
    );
    ui.painter().rect_filled(body, 1.0, icon_color);
    let cone = vec![
        egui::pos2(center.x - 7.0, center.y - 3.0),
        egui::pos2(center.x - 2.0, center.y - 8.0),
        egui::pos2(center.x - 2.0, center.y + 8.0),
        egui::pos2(center.x - 7.0, center.y + 3.0),
    ];
    ui.painter()
        .add(egui::Shape::convex_polygon(cone, icon_color, Stroke::NONE));
    if sound_on {
        for radius in [5.0_f32, 9.0_f32] {
            let mut points = Vec::new();
            for step in 0..=12 {
                let angle = -0.9 + 1.8 * step as f32 / 12.0;
                points.push(egui::pos2(
                    center.x - 1.0 + radius * angle.cos(),
                    center.y + radius * angle.sin(),
                ));
            }
            ui.painter()
                .add(egui::Shape::line(points, Stroke::new(1.8_f32, icon_color)));
        }
    } else {
        let x_center = center.x + 3.5;
        ui.painter().line_segment(
            [
                egui::pos2(x_center - 4.0, center.y - 4.0),
                egui::pos2(x_center + 4.0, center.y + 4.0),
            ],
            Stroke::new(2.0_f32, icon_color),
        );
        ui.painter().line_segment(
            [
                egui::pos2(x_center - 4.0, center.y + 4.0),
                egui::pos2(x_center + 4.0, center.y - 4.0),
            ],
            Stroke::new(2.0_f32, icon_color),
        );
    }
    let response = response.on_hover_cursor(if enabled {
        egui::CursorIcon::PointingHand
    } else {
        egui::CursorIcon::Default
    });
    let response = if enabled {
        response.on_hover_text(if sound_on {
            "Выключить звук"
        } else {
            "Включить звук"
        })
    } else {
        response
    };
    enabled && response.clicked()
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
    enabled: bool,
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
            .add_enabled(
                enabled,
                egui::Button::new(RichText::new(button_label).size(11.0).color(INPUT_TEXT))
                    .fill(Color32::WHITE),
            )
            .clicked();
        changed = ui
            .add_enabled(
                enabled,
                egui::TextEdit::singleline(value)
                    .hint_text(RichText::new(hint).color(INPUT_HINT))
                    .text_color(INPUT_TEXT)
                    .desired_width(input_width),
            )
            .changed();
    });
    (clicked, changed)
}

/// Обновляет выбор аккаунта в списке площадки. Для Gemini допускается только
/// один выбранный аккаунт: отметка другого заменяет предыдущий.
fn update_account_selection(
    platform: AccountPlatform,
    selected: &mut Vec<PublishAccount>,
    account: &PublishAccount,
    checked: bool,
) {
    if !checked {
        selected.retain(|item| item.id != account.id);
        return;
    }
    if platform == AccountPlatform::Gemini {
        selected.clear();
    } else {
        selected.retain(|item| item.id != account.id);
    }
    selected.push(account.clone());
}

/// Блок площадки в режиме «Прислать в телеграм»: галочка включения и поле
/// «Введите аккаунт телеграм» вместо списка браузерных аккаунтов. Доступ
/// площадки в Telegram не используется и не показывается.
fn draw_telegram_platform_accounts(
    ui: &mut egui::Ui,
    title: &str,
    enabled: &mut bool,
    telegram: &mut String,
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(11.0).color(MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.checkbox(enabled, "");
        });
    });
    if !*enabled {
        return;
    }
    ui.add_space(8.0);
    ui.label(
        RichText::new("Введите аккаунт телеграм")
            .size(11.0)
            .color(MUTED),
    );
    ui.add(
        egui::TextEdit::singleline(telegram)
            .hint_text(RichText::new("@username или числовой ID").color(INPUT_HINT))
            .text_color(INPUT_TEXT)
            .desired_width(f32::INFINITY),
    );
}

/// Заголовок площадки с галочкой включения и кнопкой «Выберите аккаунты».
/// Список аккаунтов раскрывается под кнопкой: у каждого аккаунта галочка
/// выбора, кнопки «Переименовать» (с полем ввода нового имени) и «Удалить».
/// Возвращает действие, выбранное в строке аккаунта за этот кадр.
fn draw_platform_accounts(
    ui: &mut egui::Ui,
    platform: AccountPlatform,
    available: &[PublishAccount],
    enabled: &mut bool,
    selected: &mut Vec<PublishAccount>,
    picker_open: &mut Option<AccountPlatform>,
    rename: &mut Option<AccountRenameDraft>,
) -> Option<PlatformAccountAction> {
    if platform == AccountPlatform::Gemini && selected.len() > 1 {
        selected.truncate(1);
    }
    let title = match platform {
        AccountPlatform::TikTok => "Аккаунты TikTok",
        AccountPlatform::YouTube => "Аккаунты YouTube",
        AccountPlatform::Gemini => "Аккаунты Gemini",
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(11.0).color(MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.checkbox(enabled, "");
        });
    });
    if !*enabled {
        return None;
    }
    ui.add_space(8.0);
    let picker_button = egui::Button::new(
        RichText::new("Выберите аккаунты")
            .size(11.0)
            .color(INPUT_TEXT)
            .strong(),
    )
    .fill(Color32::WHITE)
    .rounding(7.0)
    .min_size(Vec2::new(ui.available_width(), 28.0));
    if ui.add(picker_button).clicked() {
        *picker_open = if *picker_open == Some(platform) {
            None
        } else {
            Some(platform)
        };
        if rename
            .as_ref()
            .is_some_and(|draft| Some(draft.platform) != *picker_open)
        {
            *rename = None;
        }
    }
    ui.add_space(4.0);
    let mut action = None;
    if *picker_open == Some(platform) && !available.is_empty() {
        ui.add_space(4.0);
        egui::Frame::none()
            .fill(Color32::from_rgb(24, 28, 37))
            .rounding(7.0)
            .inner_margin(egui::Margin::same(8.0))
            .show(ui, |ui| {
                for account in available {
                    ui.horizontal(|ui| {
                        let mut checked = selected.iter().any(|item| item.id == account.id);
                        if ui.checkbox(&mut checked, "").changed() {
                            update_account_selection(platform, selected, account, checked);
                        }
                        let is_renaming = rename.as_ref().is_some_and(|draft| {
                            draft.platform == platform && draft.id == account.id
                        });
                        if is_renaming {
                            let mut commit_name: Option<String> = None;
                            let mut cancel = false;
                            {
                                let draft =
                                    rename.as_mut().expect("черновик переименования открыт");
                                let text_id = ui.make_persistent_id((
                                    "account_rename",
                                    platform.key(),
                                    account.id.as_str(),
                                ));
                                let response = ui.add(
                                    egui::TextEdit::singleline(&mut draft.name)
                                        .id(text_id)
                                        .desired_width(150.0)
                                        .text_color(INPUT_TEXT),
                                );
                                if draft.focus {
                                    response.request_focus();
                                    draft.focus = false;
                                }
                                if response.lost_focus()
                                    && ui.input(|input| input.key_pressed(egui::Key::Enter))
                                    && !draft.name.trim().is_empty()
                                {
                                    commit_name = Some(draft.name.trim().to_owned());
                                }
                                if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                                    cancel = true;
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let cancel_button = egui::Button::new(
                                        RichText::new("Отмена").size(10.0).color(INPUT_TEXT),
                                    )
                                    .fill(Color32::WHITE)
                                    .rounding(7.0);
                                    if ui.add(cancel_button).clicked() {
                                        cancel = true;
                                    }
                                    let save_button = egui::Button::new(
                                        RichText::new("Сохранить").size(10.0).color(INPUT_TEXT),
                                    )
                                    .fill(Color32::WHITE)
                                    .rounding(7.0);
                                    if ui
                                        .add_enabled(!draft.name.trim().is_empty(), save_button)
                                        .clicked()
                                    {
                                        commit_name = Some(draft.name.trim().to_owned());
                                    }
                                });
                            }
                            if cancel {
                                *rename = None;
                            } else if let Some(name) = commit_name {
                                action = Some(PlatformAccountAction::Rename {
                                    id: account.id.clone(),
                                    name,
                                });
                            }
                        } else {
                            ui.label(RichText::new(&account.name).size(11.0).color(TEXT));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let delete_button = egui::Button::new(
                                    RichText::new("Удалить").size(10.0).color(INPUT_TEXT),
                                )
                                .fill(Color32::WHITE)
                                .rounding(7.0);
                                if ui.add(delete_button).clicked() {
                                    action =
                                        Some(PlatformAccountAction::Delete(account.id.clone()));
                                }
                                let rename_button = egui::Button::new(
                                    RichText::new("Переименовать").size(10.0).color(INPUT_TEXT),
                                )
                                .fill(Color32::WHITE)
                                .rounding(7.0);
                                if ui.add(rename_button).clicked() {
                                    *rename = Some(AccountRenameDraft {
                                        platform,
                                        id: account.id.clone(),
                                        name: account.name.clone(),
                                        focus: true,
                                    });
                                }
                            });
                        }
                    });
                }
            });
    }
    action
}

/// Секция превью площадки в карточке публикации: выбранный файл, кнопка
/// «Загрузить превью» с выбором своего фото или генерацией через Qwen и
/// удаление превью.
fn draw_publication_preview_controls(
    ui: &mut egui::Ui,
    preview: &str,
    preview_text: &mut String,
    preview_keywords: &mut String,
    menu_open: bool,
    generating: bool,
    source_available: bool,
    can_regenerate: bool,
    text_generating: bool,
    can_generate_text: bool,
) -> Option<PreviewUiAction> {
    let mut action = None;
    let trimmed = preview.trim();
    ui.label(RichText::new("Превью").size(11.0).color(MUTED));
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        let load_label = if generating {
            "Генерация превью…"
        } else {
            "Загрузить превью"
        };
        let load_enabled = source_available && !generating;
        let load_button = egui::Button::new(
            RichText::new(load_label)
                .size(11.0)
                .color(INPUT_TEXT)
                .strong(),
        )
        .fill(Color32::WHITE)
        .rounding(7.0);
        if ui.add_enabled(load_enabled, load_button).clicked() {
            action = Some(PreviewUiAction::ToggleMenu);
        }
        if !trimmed.is_empty() {
            let clear_button =
                egui::Button::new(RichText::new("Удалить").size(11.0).color(INPUT_TEXT))
                    .fill(Color32::WHITE)
                    .rounding(7.0);
            if ui.add(clear_button).clicked() {
                action = Some(PreviewUiAction::Clear);
            }
        }
    });
    if menu_open && !generating {
        ui.add_space(4.0);
        ui.vertical(|ui| {
            let width = ui.available_width();
            let choose_button = egui::Button::new(
                RichText::new("Выбрать фото")
                    .size(11.0)
                    .color(INPUT_TEXT)
                    .strong(),
            )
            .fill(Color32::WHITE)
            .rounding(7.0)
            .min_size(Vec2::new(width, 28.0));
            if ui.add(choose_button).clicked() {
                action = Some(PreviewUiAction::ChoosePhoto);
            }
            ui.add_space(4.0);
            let generate_button = egui::Button::new(
                RichText::new("Взять из видео")
                    .size(11.0)
                    .color(INPUT_TEXT)
                    .strong(),
            )
            .fill(Color32::WHITE)
            .rounding(7.0)
            .min_size(Vec2::new(width, 28.0));
            if ui.add_enabled(source_available, generate_button).clicked() {
                action = Some(PreviewUiAction::Generate);
            }
            ui.add_space(4.0);
            let regenerate_button = egui::Button::new(
                RichText::new("Догенерировать превью")
                    .size(11.0)
                    .color(INPUT_TEXT)
                    .strong(),
            )
            .fill(Color32::WHITE)
            .rounding(7.0)
            .min_size(Vec2::new(width, 28.0));
            if ui.add_enabled(can_regenerate, regenerate_button).clicked() {
                action = Some(PreviewUiAction::RegenerateWithGemini);
            }
            ui.add_space(6.0);
            ui.label(RichText::new("Текст для превью").size(11.0).color(MUTED));
            ui.add_space(2.0);
            ui.add(
                egui::TextEdit::multiline(preview_text)
                    .char_limit(PUBLICATION_DESCRIPTION_LIMIT)
                    .hint_text(RichText::new("Надпись на превью…").color(INPUT_HINT))
                    .text_color(INPUT_TEXT)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
            clamp_preview_text_input(preview_text);
            ui.add_space(4.0);
            ui.add(
                egui::TextEdit::singleline(preview_keywords)
                    .char_limit(PUBLICATION_KEYWORDS_LIMIT)
                    .hint_text(RichText::new("Ввести ключевые слова...").color(INPUT_HINT))
                    .text_color(INPUT_TEXT)
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(4.0);
            let generate_text_label = if text_generating {
                "Генерация текста…"
            } else {
                "Сгенерировать текст"
            };
            let generate_text_button = egui::Button::new(
                RichText::new(generate_text_label)
                    .size(11.0)
                    .color(INPUT_TEXT)
                    .strong(),
            )
            .fill(Color32::WHITE)
            .rounding(7.0)
            .min_size(Vec2::new(width, 28.0));
            if ui
                .add_enabled(can_generate_text, generate_text_button)
                .clicked()
            {
                action = Some(PreviewUiAction::GenerateText);
            }
            ui.add_space(4.0);
            let cancel_button = egui::Button::new(RichText::new("Отмена").size(11.0).color(MUTED))
                .fill(Color32::from_rgb(24, 28, 37))
                .rounding(7.0)
                .min_size(Vec2::new(width, 26.0));
            if ui.add(cancel_button).clicked() {
                action = Some(PreviewUiAction::ToggleMenu);
            }
        });
    }
    action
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

/// Выбор цвета; пока `enabled == false`, цвет менять нельзя, а открытая
/// палитра закрывается.
fn color_field_enabled(
    ui: &mut egui::Ui,
    color: &mut Color32,
    popup_position: Option<egui::Pos2>,
    enabled: bool,
) {
    let [red, green, blue, _] = color.to_srgba_unmultiplied();
    *color = Color32::from_rgb(red, green, blue);

    let popup_id = ui.auto_id_with("opaque-color-picker");
    let swatch = egui::Button::new("")
        .fill(if enabled {
            *color
        } else {
            color.gamma_multiply(0.35)
        })
        .stroke(Stroke::NONE)
        .rounding(4.0);
    let response = ui.add_enabled_ui(enabled, |ui| ui.add_sized(Vec2::new(24.0, 20.0), swatch));
    let response = response.inner;
    if !enabled {
        if ui.memory(|memory| memory.is_popup_open(popup_id)) {
            ui.memory_mut(|memory| memory.close_popup());
        }
        return;
    }
    if response.clicked() {
        ui.memory_mut(|memory| memory.toggle_popup(popup_id));
    }

    if ui.memory(|memory| memory.is_popup_open(popup_id)) {
        let popup_response = egui::Area::new(popup_id)
            .kind(egui::UiKind::Picker)
            .order(egui::Order::Foreground)
            .constrain(false)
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

fn gif_frame_at(frames: &[zalipalki::GifFrame], elapsed: Duration) -> usize {
    let total: Duration = frames.iter().map(|frame| frame.delay).sum();
    let total_nanos = total.as_nanos();
    if total_nanos == 0 {
        return 0;
    }
    let mut remaining = Duration::from_nanos((elapsed.as_nanos() % total_nanos) as u64);
    for (index, frame) in frames.iter().enumerate() {
        if remaining < frame.delay {
            return index;
        }
        remaining -= frame.delay;
    }
    0
}

fn zalipalka_slider(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    min: f32,
    max: f32,
    decimals: usize,
) -> bool {
    let width = ui.available_width();
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, 32.0), egui::Sense::click_and_drag());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let track = egui::Rect::from_min_max(
        egui::pos2(rect.left(), rect.bottom() - 6.0),
        egui::pos2(rect.right(), rect.bottom() - 2.0),
    );
    let mut changed = false;
    if response.dragged() || response.clicked() {
        if let Some(pointer) = response.interact_pointer_pos() {
            let t = ((pointer.x - track.left()) / track.width()).clamp(0.0, 1.0);
            let mut next = min + t * (max - min);
            if decimals == 0 {
                next = next.round();
            }
            *value = next.clamp(min, max);
            changed = true;
        }
    }
    let t = ((*value - min) / (max - min)).clamp(0.0, 1.0);
    let painter = ui.painter();
    painter.text(
        egui::pos2(rect.left(), rect.top()),
        egui::Align2::LEFT_TOP,
        label,
        egui::FontId::proportional(10.5),
        MUTED,
    );
    painter.text(
        egui::pos2(rect.right(), rect.top()),
        egui::Align2::RIGHT_TOP,
        format!("{:.*}", decimals, *value),
        egui::FontId::monospace(10.5),
        TEXT,
    );
    painter.rect_filled(track, 2.0, PANEL_LIGHT);
    painter.rect_filled(
        egui::Rect::from_min_max(
            track.min,
            egui::pos2(track.left() + track.width() * t, track.bottom()),
        ),
        2.0,
        ACCENT,
    );
    painter.circle_filled(
        egui::pos2(track.left() + track.width() * t, track.center().y),
        5.0,
        ACCENT,
    );
    changed
}

fn selectable_chip<T: PartialEq + Copy>(ui: &mut egui::Ui, selected: &mut T, value: T, text: &str) {
    let is_selected = *selected == value;
    // Недоступная кнопка светлее и серее: сама egui не затемняет явно
    // заданные цвета.
    let enabled = ui.is_enabled();
    let (text_color, fill) = match (enabled, is_selected) {
        (true, true) => (INPUT_TEXT, Color32::from_rgb(225, 221, 255)),
        (true, false) => (INPUT_TEXT, Color32::WHITE),
        (false, true) => (
            Color32::from_rgb(150, 155, 165),
            Color32::from_rgb(98, 100, 118),
        ),
        (false, false) => (
            Color32::from_rgb(150, 155, 165),
            Color32::from_rgb(70, 74, 86),
        ),
    };
    let button = egui::Button::new(RichText::new(text).size(11.0).color(text_color).strong())
        .fill(fill)
        .rounding(7.0);
    if ui.add(button).clicked() {
        *selected = value;
    }
}

fn whisper_model_combo(ui: &mut egui::Ui, model: &mut String) {
    model_combo(
        ui,
        "subtitle-whisper-model",
        model,
        &WHISPER_MODELS,
        RECOMMENDED_WHISPER_MODEL,
        Some(FAST_WHISPER_MODEL),
    );
}

fn gigaam_model_combo(ui: &mut egui::Ui, model: &mut String) {
    model_combo(
        ui,
        "subtitle-gigaam-model",
        model,
        &GIGAAM_MODELS,
        RECOMMENDED_GIGAAM_MODEL,
        Some(FAST_GIGAAM_MODEL),
    );
}

fn model_combo(
    ui: &mut egui::Ui,
    id_salt: &str,
    model: &mut String,
    models: &[&str],
    recommended: &str,
    fast: Option<&str>,
) {
    ui.scope(|combo_ui| {
        let style = combo_ui.style_mut();
        style.visuals.override_text_color = Some(Color32::BLACK);
        style.visuals.extreme_bg_color = Color32::WHITE;
        style.visuals.faint_bg_color = Color32::WHITE;
        style.visuals.window_fill = Color32::WHITE;
        style.visuals.panel_fill = Color32::WHITE;
        style.visuals.widgets.inactive.bg_fill = Color32::WHITE;
        style.visuals.widgets.inactive.weak_bg_fill = Color32::WHITE;
        style.visuals.widgets.inactive.bg_stroke = Stroke::NONE;
        style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, Color32::BLACK);
        style.visuals.widgets.hovered.bg_fill = Color32::WHITE;
        style.visuals.widgets.hovered.weak_bg_fill = Color32::WHITE;
        style.visuals.widgets.hovered.bg_stroke = Stroke::NONE;
        style.visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::BLACK);
        style.visuals.widgets.active.bg_fill = Color32::WHITE;
        style.visuals.widgets.active.weak_bg_fill = Color32::WHITE;
        style.visuals.widgets.active.bg_stroke = Stroke::NONE;
        style.visuals.widgets.open.bg_fill = Color32::WHITE;
        style.visuals.widgets.open.weak_bg_fill = Color32::WHITE;
        style.visuals.widgets.open.bg_stroke = Stroke::NONE;
        style.visuals.selection.bg_fill = Color32::from_rgb(225, 221, 255);

        let selected_text = if model.is_empty() {
            RichText::new("Не выбрана")
                .size(11.0)
                .color(Color32::from_rgb(95, 101, 112))
        } else if model.as_str() == recommended {
            RichText::new(format!("{model} (рекомендуемая)"))
                .size(11.0)
                .color(Color32::BLACK)
        } else if fast == Some(model.as_str()) {
            RichText::new(format!("{model} (быстрее)"))
                .size(11.0)
                .color(Color32::BLACK)
        } else {
            RichText::new(model.clone())
                .size(11.0)
                .color(Color32::BLACK)
        };

        egui::ComboBox::from_id_salt(id_salt)
            .width(190.0)
            .selected_text(selected_text)
            .show_ui(combo_ui, |popup_ui| {
                popup_ui.style_mut().visuals.override_text_color = Some(Color32::BLACK);
                popup_ui.style_mut().visuals.window_fill = Color32::WHITE;
                popup_ui.style_mut().visuals.panel_fill = Color32::WHITE;
                popup_ui.style_mut().visuals.widgets.inactive.bg_fill = Color32::WHITE;
                popup_ui.style_mut().visuals.widgets.hovered.bg_fill =
                    Color32::from_rgb(225, 221, 255);
                popup_ui.style_mut().visuals.widgets.hovered.weak_bg_fill =
                    Color32::from_rgb(225, 221, 255);
                popup_ui.style_mut().visuals.selection.bg_fill = Color32::from_rgb(225, 221, 255);
                popup_ui.selectable_value(
                    model,
                    String::new(),
                    RichText::new("Не выбрана")
                        .size(12.0)
                        .color(Color32::from_rgb(95, 101, 112)),
                );
                for available_model in models {
                    let label = if *available_model == recommended {
                        format!("{available_model} (рекомендуемая)")
                    } else if fast == Some(*available_model) {
                        format!("{available_model} (быстрее)")
                    } else {
                        (*available_model).to_owned()
                    };
                    popup_ui.selectable_value(
                        model,
                        (*available_model).to_owned(),
                        RichText::new(label).size(12.0).color(Color32::BLACK),
                    );
                }
            });
    });
}

/// Переключаемая кнопка-чип: при нажатии меняет состояние на противоположное.
fn toggle_chip(ui: &mut egui::Ui, active: &mut bool, text: &str) -> bool {
    toggle_chip_enabled(ui, active, true, text)
}

fn toggle_chip_enabled(ui: &mut egui::Ui, active: &mut bool, enabled: bool, text: &str) -> bool {
    let button = egui::Button::new(
        RichText::new(text)
            .size(11.0)
            .color(if enabled {
                INPUT_TEXT
            } else {
                Color32::from_rgb(150, 155, 165)
            })
            .strong(),
    )
    .fill(if *active {
        Color32::from_rgb(225, 221, 255)
    } else {
        Color32::WHITE
    })
    .rounding(7.0);
    if ui.add_enabled(enabled, button).clicked() {
        *active = !*active;
        true
    } else {
        false
    }
}

fn preview_random_fraction(state: &mut u64) -> f64 {
    let mut value = *state;
    if value == 0 {
        value = 0x9E37_79B9_7F4A_7C15;
    }
    value ^= value << 13;
    value ^= value >> 7;
    value ^= value << 17;
    *state = value;
    (value >> 11) as f64 / ((1_u64 << 53) as f64)
}

fn extract_preview_candidate_frame(
    input: &Path,
    timestamp: f64,
    output: &Path,
) -> Result<(), String> {
    let mut command = hidden_command("ffmpeg");
    command.args(["-y", "-v", "error"]);
    if timestamp > 0.0 {
        command.args(["-ss", &format!("{timestamp:.3}")]);
    }
    command
        .arg("-i")
        .arg(input)
        .args([
            "-frames:v",
            "1",
            "-vf",
            &format!("scale={PREVIEW_CANDIDATE_WIDTH}:-2:flags=lanczos"),
            "-q:v",
            "3",
        ])
        .arg(output);
    run_command(&mut command, "Извлечение кадра для превью")?;
    if fs::metadata(output).map(|meta| meta.len()).unwrap_or(0) == 0 {
        let _ = fs::remove_file(output);
        return Err("FFmpeg не создал кадр для превью".to_owned());
    }
    Ok(())
}

fn extract_preview_full_frame(input: &Path, timestamp: f64, output: &Path) -> Result<(), String> {
    let mut command = hidden_command("ffmpeg");
    command.args(["-y", "-v", "error"]);
    if timestamp > 0.0 {
        command.args(["-ss", &format!("{timestamp:.3}")]);
    }
    command
        .arg("-i")
        .arg(input)
        .args(["-frames:v", "1", "-q:v", "2"])
        .arg(output);
    run_command(&mut command, "Извлечение лучшего кадра превью")?;
    if fs::metadata(output).map(|meta| meta.len()).unwrap_or(0) == 0 {
        let _ = fs::remove_file(output);
        return Err("FFmpeg не создал лучший кадр превью".to_owned());
    }
    Ok(())
}

/// Запускает Python-скрипт с Qwen3.5-9B для выбора лучшего из подготовленных
/// кадров. Возвращает индекс кадра с нуля; при нераспознанном номере берёт
/// первый кадр.
fn run_qwen_preview_selection(
    frames: &[PathBuf],
    choice_file: &Path,
    tx: &Sender<WorkerMessage>,
) -> Result<usize, String> {
    let script = transcription_script_path("select_preview_frame.py")?;
    let models_dir = models_directory()?;
    let mut command = hidden_command("python");
    command
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .arg(script)
        .arg("--frames")
        .args(frames)
        .arg("--models-dir")
        .arg(&models_dir)
        .arg("--output")
        .arg(choice_file);
    let output = command
        .output()
        .map_err(|error| format!("Не удалось запустить Python для выбора превью: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let details = if !stderr.trim().is_empty() {
            tail(&stderr, 1500)
        } else {
            tail(&stdout, 1500)
        };
        return Err(format!("Qwen не смог выбрать лучший кадр: {details}"));
    }

    let raw = match fs::read_to_string(choice_file) {
        Ok(value) => value,
        Err(error) => {
            log(
                tx,
                format!("Превью: не удалось прочитать выбор Qwen ({error}) — беру первый кадр."),
            );
            return Ok(0);
        }
    };
    match raw.trim().parse::<usize>() {
        Ok(number) if (1..=frames.len()).contains(&number) => Ok(number - 1),
        _ => {
            log(
                tx,
                format!(
                    "Превью: Qwen вернул непонятный номер кадра «{}» — беру первый кадр.",
                    raw.trim()
                ),
            );
            Ok(0)
        }
    }
}

/// Собирает вертикальное превью 1080×1920 из кадра исходного видео: эффект
/// цвета фона нарезки во весь экран, без пользовательских надписей и других
/// добавленных слоёв.
fn compose_cover(
    source_frame: &Path,
    background: BackgroundMode,
    output: &Path,
) -> Result<(), String> {
    let (source_width, source_height) = probe_video_dimensions(source_frame)?;
    let mut graph = background_filter(background, source_width, source_height);
    graph.push_str("[v0]null[v];");

    let mut command = hidden_command("ffmpeg");
    command
        .args(["-y", "-v", "error", "-i"])
        .arg(source_frame)
        .args([
            "-filter_complex",
            &graph,
            "-map",
            "[v]",
            "-frames:v",
            "1",
            "-q:v",
            "2",
        ])
        .arg(output);
    run_command(&mut command, "Сборка превью")?;
    if fs::metadata(output).map(|meta| meta.len()).unwrap_or(0) == 0 {
        let _ = fs::remove_file(output);
        return Err("FFmpeg не создал файл превью".to_owned());
    }
    Ok(())
}

/// Генерирует превью локально: 10 случайных кадров из открытой нарезки
/// исходного видео, выбор лучшего через Qwen3.5-9B, затем сборка вертикального
/// превью без пользовательских надписей.
fn generate_qwen_preview(
    input: &Path,
    settings: &PartSettings,
    segments_total: usize,
    cuts: &[CutRange],
    tx: &Sender<WorkerMessage>,
) -> Result<PathBuf, String> {
    if !input.is_file() {
        return Err(format!("Исходное видео не найдено: {}", input.display()));
    }
    let source_duration = probe_duration(input)?;
    if !source_duration.is_finite() || source_duration < 0.0 {
        return Err("FFprobe вернул некорректную длительность исходного видео".to_owned());
    }
    let duration = effective_duration(source_duration, cuts);
    if duration < 0.05 {
        return Err("После вырезания не осталось видео для превью.".to_owned());
    }
    // Отрезок открытой нарезки на шкале без вырезанных фрагментов: кадры для
    // превью берём только из него, и готовое превью принадлежит этой нарезке.
    let (range_start, range_length) = segment_range(duration, settings.slot, segments_total);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let seq = PREVIEW_JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    let workspace = TempWorkspace::create("preview")?;

    let result = (|| -> Result<PathBuf, String> {
        log(
            tx,
            format!(
                "Превью: извлекаю {PREVIEW_CANDIDATE_COUNT} случайных кадров из нарезки {} исходного видео…",
                settings.slot + 1
            ),
        );
        // Кадры-кандидаты берём только внутри отрезка открытой нарезки.
        let slice_span = (range_length - 0.05).max(0.0);
        let now_nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        let mut rng_state = now_nanos
            ^ (std::process::id() as u64).rotate_left(17)
            ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);

        let mut candidates: Vec<(f64, PathBuf)> = Vec::with_capacity(PREVIEW_CANDIDATE_COUNT);
        for index in 0..PREVIEW_CANDIDATE_COUNT {
            let timestamp = if slice_span > 0.0 {
                range_start + preview_random_fraction(&mut rng_state) * slice_span
            } else {
                range_start
            };
            // Время на шкале нарезки переводим во время исходника, чтобы кадр
            // не попал в вырезанный фрагмент.
            let source_timestamp = effective_to_source_time(source_duration, cuts, timestamp);
            let candidate_path = workspace.join(format!("candidate_{:02}.jpg", index + 1));
            let extracted =
                match extract_preview_candidate_frame(input, source_timestamp, &candidate_path) {
                    Ok(()) => Ok(source_timestamp),
                    Err(first_error) if timestamp > range_start => {
                        let fallback = effective_to_source_time(source_duration, cuts, range_start);
                        match extract_preview_candidate_frame(input, fallback, &candidate_path) {
                            Ok(()) => Ok(fallback),
                            Err(_) => Err(first_error),
                        }
                    }
                    Err(error) => Err(error),
                };
            match extracted {
                Ok(used_timestamp) => candidates.push((used_timestamp, candidate_path)),
                Err(error) => {
                    log(
                        tx,
                        format!(
                            "Превью: не удалось извлечь кадр {}/{} — пропускаю ({error}).",
                            index + 1,
                            PREVIEW_CANDIDATE_COUNT
                        ),
                    );
                }
            }
        }
        if candidates.is_empty() {
            return Err(
                "Не удалось извлечь ни одного случайного кадра из исходного видео.".to_owned(),
            );
        }
        let frames: Vec<PathBuf> = candidates.iter().map(|(_, path)| path.clone()).collect();
        log(
            tx,
            format!(
                "Превью: подготовлено кадров — {}, Qwen3.5-9B выбирает лучший…",
                frames.len()
            ),
        );
        let choice_file = workspace.join("choice.txt");
        let best_index = run_qwen_preview_selection(&frames, &choice_file, tx)?;
        let (best_timestamp, low_resolution_frame) = &candidates[best_index];
        log(
            tx,
            format!(
                "Превью: Qwen выбрал кадр {}/{}.",
                best_index + 1,
                frames.len()
            ),
        );

        let full_frame = workspace.join("best_frame.jpg");
        let source_frame = match extract_preview_full_frame(input, *best_timestamp, &full_frame) {
            Ok(()) => full_frame.as_path(),
            Err(error) => {
                log(
                    tx,
                    format!(
                        "Превью: не удалось извлечь лучший кадр в полном разрешении ({error}), использую уменьшенный кадр."
                    ),
                );
                low_resolution_frame.as_path()
            }
        };

        let preview_dir = previews_directory();
        fs::create_dir_all(&preview_dir)
            .map_err(|error| format!("Не удалось создать папку превью: {error}"))?;
        let preview_path = preview_dir.join(format!(
            "preview-{}-{}-{}.jpg",
            std::process::id(),
            stamp,
            seq
        ));
        // Сохраняем сам кадр: фон (размытие, чёрный, во весь экран) применяется
        // при показе и при публикации, поэтому его можно менять после
        // генерации.
        fs::copy(source_frame, &preview_path)
            .map_err(|error| format!("Не удалось сохранить превью: {error}"))?;
        Ok(preview_path)
    })();

    result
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
    let blurred_screen = if source_width >= source_height {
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
        duration_secs: duration,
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

/// Уменьшенный размытый фон для горизонтального видео в телефоне «Вид видео»:
/// кадр обрезается по вертикальному формату телефона и размывается.
fn blurred_video_cover_image(rgba: &[u8], width: usize, height: usize) -> egui::ColorImage {
    let Some(source) = image::RgbaImage::from_raw(width as u32, height as u32, rgba.to_vec())
    else {
        return egui::ColorImage::from_rgba_unmultiplied(
            [VIDEO_BLUR_WIDTH, VIDEO_BLUR_HEIGHT],
            &vec![0u8; VIDEO_BLUR_WIDTH * VIDEO_BLUR_HEIGHT * 4],
        );
    };
    let target_width = VIDEO_BLUR_WIDTH as u32;
    let target_height = VIDEO_BLUR_HEIGHT as u32;
    let target_aspect = target_width as f32 / target_height as f32;
    let source_aspect = width as f32 / height.max(1) as f32;
    let (crop_width, crop_height) = if source_aspect > target_aspect {
        (
            ((height as f32 * target_aspect).round() as u32).clamp(1, width as u32),
            height as u32,
        )
    } else {
        (
            width as u32,
            ((width as f32 / target_aspect).round() as u32).clamp(1, height as u32),
        )
    };
    let crop_x = (width as u32 - crop_width) / 2;
    let crop_y = (height as u32 - crop_height) / 2;
    let cropped =
        image::imageops::crop_imm(&source, crop_x, crop_y, crop_width, crop_height).to_image();
    let resized = image::imageops::resize(
        &cropped,
        target_width,
        target_height,
        image::imageops::FilterType::Triangle,
    );
    let blurred = image::imageops::blur(&resized, 4.0);
    egui::ColorImage::from_rgba_unmultiplied(
        [target_width as usize, target_height as usize],
        blurred.as_raw(),
    )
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

/// Рисует корпус телефона и чёрный экран; возвращает прямоугольник экрана и
/// его скругление, чтобы содержимое и рамка рисовались одинаково у обоих
/// телефонов в карточке предпросмотра.
fn paint_phone_body(ui: &egui::Ui, phone: egui::Rect, preview_scale: f32) -> (egui::Rect, f32) {
    ui.painter()
        .rect_filled(phone, 13.0, Color32::from_rgb(70, 75, 85));
    let screen = phone.shrink(5.0 * preview_scale);
    let screen_rounding = 9.0 * preview_scale;
    ui.painter()
        .rect_filled(screen, screen_rounding, Color32::BLACK);
    (screen, screen_rounding)
}

fn paint_phone_placeholder(ui: &egui::Ui, screen: egui::Rect, preview_scale: f32) {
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

fn probe_video_dimensions(input: &Path) -> Result<(usize, usize), String> {
    let output = hidden_command("ffprobe")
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

fn normalize_preview_rgba(rgba: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || rgba.len() % 4 != 0 {
        return None;
    }
    let pixel_count = rgba.len() / 4;
    if pixel_count % width != 0 {
        return None;
    }
    let actual_height = pixel_count / width;
    if actual_height == 0 || actual_height.abs_diff(height) > 2 || actual_height == height {
        return None;
    }

    let actual = image::RgbaImage::from_raw(width as u32, actual_height as u32, rgba.to_vec())?;
    Some(
        image::imageops::resize(
            &actual,
            width as u32,
            height as u32,
            image::imageops::FilterType::Triangle,
        )
        .into_raw(),
    )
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
    let mut command = hidden_command("ffmpeg");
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
        if let Some(normalized) = normalize_preview_rgba(&output.stdout, width, height) {
            return Ok(normalized);
        }
        return Err(format!(
            "FFmpeg вернул кадр неожиданного размера ({} байт вместо {expected_len})",
            output.stdout.len()
        ));
    }
    Ok(output.stdout)
}

/// Запущенный процесс ffplay и поток чтения его stderr для показа ошибок в журнале.
struct PreviewAudioProcess {
    child: Child,
    stderr_reader: Option<thread::JoinHandle<String>>,
}

/// Аргументы запуска ffplay для звука предпросмотра (без ключа `-dn`, которого нет у ffplay).
fn preview_audio_args(path: &Path, start: f64, speed: f64) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = vec![
        "-nodisp".into(),
        "-autoexit".into(),
        "-loglevel".into(),
        "error".into(),
        "-vn".into(),
        "-sn".into(),
        "-ss".into(),
        format!("{start:.3}").into(),
    ];
    if let Some(filter) = audio_tempo_filter(speed) {
        args.push("-af".into());
        args.push(filter.into());
    }
    args.push("-i".into());
    args.push(path.as_os_str().to_owned());
    args
}

fn spawn_preview_audio_stderr_reader(
    mut stderr: std::process::ChildStderr,
) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut collected = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            match stderr.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    const MAX_BYTES: usize = 8192;
                    let remaining = MAX_BYTES.saturating_sub(collected.len());
                    if remaining > 0 {
                        collected.extend_from_slice(&chunk[..read.min(remaining)]);
                    }
                }
            }
        }
        String::from_utf8_lossy(&collected).trim().to_owned()
    })
}

/// Формирует текст ошибки ffplay для журнала. Проверяет также непустой stderr,
/// так как ffplay может выйти с кодом 0 даже при ошибке открытия или фильтрации.
fn format_preview_audio_exit_error(success: bool, stderr: &str) -> Option<String> {
    let details = stderr.trim();
    if !details.is_empty() {
        Some(format!(
            "Звук предпросмотра не запустился (ffplay): {}",
            tail(details, 500)
        ))
    } else if !success {
        Some("Звук предпросмотра не запустился (ffplay завершился с ошибкой).".to_owned())
    } else {
        None
    }
}

/// ffplay (звук предпросмотра) найден в PATH; проверяется один раз за запуск.
fn ffplay_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| tool_exists("ffplay"))
}

fn tool_exists(name: &str) -> bool {
    hidden_command(name)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Встраивает изображение превью в готовый MP4 как прикреплённую обложку
/// (`attached_pic`), чтобы плееры и платформы могли показать его без
/// отдельной загрузки. Исходный файл заменяется атомарным переименованием.
fn embed_preview_in_video(video: &Path, preview: &Path) -> Result<(), String> {
    let parent = video
        .parent()
        .ok_or_else(|| "У видео нет папки для временного файла превью".to_owned())?;
    let file_name = video
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("video.mp4");
    let seq = WORKSPACE_JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp_path = parent.join(format!(
        ".{file_name}.preview-{}-{seq}.mp4",
        std::process::id()
    ));
    let _ = fs::remove_file(&temp_path);
    let mut command = hidden_command("ffmpeg");
    command
        .args(["-y", "-v", "error", "-i"])
        .arg(video)
        .arg("-i")
        .arg(preview)
        .args([
            "-map",
            "0",
            "-map",
            "1",
            "-c",
            "copy",
            "-c:v:1",
            "mjpeg",
            "-pix_fmt:v:1",
            "yuvj420p",
            "-disposition:v:1",
            "attached_pic",
            "-movflags",
            "+faststart",
        ])
        .arg(&temp_path);
    let result = run_command(&mut command, "Встраивание превью в видео");
    if let Err(error) = result {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    if fs::metadata(&temp_path).map(|meta| meta.len()).unwrap_or(0) == 0 {
        let _ = fs::remove_file(&temp_path);
        return Err("FFmpeg не создал файл видео со встроенным превью".to_owned());
    }
    if let Err(error) = fs::rename(&temp_path, video) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!(
            "Не удалось заменить видео файлом со встроенным превью: {error}"
        ));
    }
    Ok(())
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

    let source_duration = probe_duration(&config.input)?;
    let expected_duration = effective_duration(source_duration, &config.cuts);
    if expected_duration < 0.1 {
        return Err("После вырезания не осталось видео.".to_owned());
    }
    let available_parts = config.parts.clamp(1, MAX_PARTS);
    let selected_part = config.selected_part.min(available_parts - 1);
    let part_settings: Vec<PartSettings> = (0..available_parts)
        .map(|index| {
            config
                .part_settings
                .get(index)
                .or_else(|| config.part_settings.last())
                .cloned()
                .unwrap_or_default()
        })
        .collect();
    let settings = &part_settings[selected_part];
    // Отрезок исходного видео закреплён за нарезкой: он не сдвигается, когда
    // соседние нарезки уже обработаны и убраны из списка.
    let slot = settings.slot;
    let count = config.segments_total.max(slot + 1).max(1);
    let split = count > 1;
    let part_plans: Vec<PartPublishPlan> = vec![config
        .publish
        .get(selected_part)
        .cloned()
        .unwrap_or_default()];
    let upload_total: usize = part_plans
        .iter()
        .map(|plan| plan.targets.len() + plan.telegram.len())
        .sum();
    let render_share = if upload_total > 0 {
        1.0 / (1.0 + upload_total as f32)
    } else {
        1.0
    };
    let source_size = probe_video_dimensions(&config.input)?;
    let audio = has_audio(&config.input)?;
    let banner = config
        .banner
        .as_ref()
        .filter(|banner| banner.is_file())
        .map(|banner| banner.as_path());
    let banner_dimensions = banner.map(probe_video_dimensions).transpose()?;
    let banner_duration = banner.map(|banner| {
        if is_still_image(banner) {
            BANNER_IMAGE_DISPLAY_SECS
        } else {
            probe_duration(banner)
                .map(|duration| duration.clamp(0.2, BANNER_PAUSE_MAX_SECS))
                .unwrap_or(BANNER_IMAGE_DISPLAY_SECS)
        }
    });
    let banner_audio = banner.map(has_audio).transpose()?.unwrap_or(false);
    let workspace = TempWorkspace::create("render")?;
    let font_path = workspace.join("Rubik.ttf");

    log(
        tx,
        format!("Исходное видео: {} сек.", source_duration.round()),
    );
    if !config.cuts.is_empty() {
        log(
            tx,
            format!(
                "Вырезано фрагментов: {}, длительность после вырезания: {} сек.",
                config.cuts.len(),
                expected_duration.round()
            ),
        );
    }
    log(
        tx,
        if split {
            format!("Запуск нарезки {} из {}", slot + 1, count)
        } else {
            "Запуск обработки видео".to_owned()
        },
    );
    if let Some(banner_path) = config.banner.as_ref() {
        if !banner_path.is_file() {
            log(
                tx,
                format!("Баннер не найден, пропускаю: {}", banner_path.display()),
            );
        }
    }

    let mut progress = ProgressReporter::new(tx);
    let result = (|| {
        fs::write(&font_path, include_bytes!("../assets/Rubik.ttf"))
            .map_err(|e| format!("Не удалось подготовить шрифт Rubik: {e}"))?;
        // Вырезанные фрагменты удаляются из исходника один раз, после чего
        // нарезка, субтитры и длительность считаются по оставшемуся видео.
        let clean_share = if config.cuts.is_empty() { 0.0 } else { 0.12 };
        let mut working_input = config.input.clone();
        let mut working_duration = expected_duration;
        let mut working_cues = config.subtitle_cues.clone();
        if !config.cuts.is_empty() {
            let clean_path = workspace.join("source_without_cuts.mp4");
            log(tx, "Удаляю вырезанные фрагменты из исходника…".to_owned());
            remove_cut_ranges(
                &config.input,
                &config.cuts,
                &clean_path,
                audio,
                &mut |fraction: f32| {
                    progress.report(render_share * clean_share * fraction.clamp(0.0, 1.0));
                },
            )?;
            working_duration = probe_duration(&clean_path)?;
            working_cues =
                map_cues_through_cuts(&config.subtitle_cues, &config.cuts, source_duration);
            working_input = clean_path;
            log(
                tx,
                format!(
                    "Вырезанные фрагменты удалены, длительность: {} сек.",
                    working_duration.round()
                ),
            );
        }
        // Субтитры уже загружены или извлечены один раз при выборе источника
        // в карточке «Медиафайлы» и пришли в задании готовым кэшем.
        let part_base = clean_share;
        let part_span = 1.0 - clean_share;
        let mut rendered_paths: Vec<PathBuf> = Vec::new();
        {
            let index = slot;
            let part_number = index + 1;
            let (start, part_duration) = segment_range(working_duration, slot, count);
            let has_speed = (settings.speed - 1.0).abs() > 0.01;
            let has_header = !settings.header.is_empty();
            let has_footer = !settings.footer.is_empty();
            let has_center = !settings.center.is_empty();
            // Whisper пишет SRT уже по словам с реальными метками времени.
            // На видео показывается ровно одно слово, а те же пословные
            // интервалы управляют цензурой звука.
            let bad_words = if settings.censor {
                Some(censor::BadWords::load().map_err(|error| format!("Цензура: {error}"))?)
            } else {
                None
            };
            let words = if settings.use_subtitles || settings.censor {
                clip_cues(&word_level_cues(&working_cues), start, part_duration)
            } else {
                Vec::new()
            };
            let censor_ranges = match (settings.censor && audio, bad_words.as_ref()) {
                (true, Some(bad_words)) => profanity_ranges(&words, bad_words),
                _ => Vec::new(),
            };
            let mut clipped_cues = if settings.use_subtitles {
                words
            } else {
                Vec::new()
            };
            if let Some(bad_words) = bad_words.as_ref() {
                for cue in &mut clipped_cues {
                    cue.text = censor::censor_text(&cue.text, bad_words);
                }
            }

            log(
                tx,
                format!(
                    "Фрагмент {part_number}/{count}: вертикальный формат, фон — {}…",
                    background_label(settings.background)
                ),
            );
            let text_parts: Vec<&str> = [
                (has_header, "заголовок"),
                (has_footer, "подвал"),
                (has_center, "надпись по центру"),
            ]
            .into_iter()
            .filter(|(present, _)| *present)
            .map(|(_, name)| name)
            .collect();
            if !text_parts.is_empty() {
                log(
                    tx,
                    format!(
                        "Фрагмент {part_number}/{count}: накладываю {}…",
                        match text_parts.as_slice() {
                            [] => String::new(),
                            [only] => (*only).to_owned(),
                            [head @ .., last] => format!("{} и {last}", head.join(", ")),
                        }
                    ),
                );
            }
            if settings.use_subtitles {
                if clipped_cues.is_empty() {
                    log(
                        tx,
                        format!("Фрагмент {part_number}/{count}: реплик нет — субтитры пропускаю"),
                    );
                } else {
                    log(
                        tx,
                        format!(
                            "Фрагмент {part_number}/{count}: субтитры, {} реплик…",
                            clipped_cues.len()
                        ),
                    );
                }
            }
            if settings.censor {
                if !audio {
                    log(
                        tx,
                        format!(
                            "Фрагмент {part_number}/{count}: цензура недоступна — в видео нет звука"
                        ),
                    );
                } else if censor_ranges.is_empty() {
                    log(
                        tx,
                        format!("Фрагмент {part_number}/{count}: мата в субтитрах не найдено"),
                    );
                } else {
                    log(
                        tx,
                        format!(
                            "Фрагмент {part_number}/{count}: цензура, слов под приглушение: {}…",
                            censor_ranges.len()
                        ),
                    );
                }
            }
            if has_speed {
                log(
                    tx,
                    format!(
                        "Фрагмент {part_number}/{count}: ускоряю до {:.1}×…",
                        settings.speed
                    ),
                );
            }
            if banner.is_some() {
                let message = match settings.banner_mode {
                    BannerMode::LoopBottom => {
                        format!("Фрагмент {part_number}/{count}: накладываю баннер…")
                    }
                    BannerMode::CenterPause => format!(
                        "Фрагмент {part_number}/{count}: показываю баннер по центру с паузой видео…"
                    ),
                };
                log(tx, message);
                if settings.banner_remove_green {
                    log(
                        tx,
                        format!("Фрагмент {part_number}/{count}: удаляю зелёный фон с баннера…"),
                    );
                }
            }

            let file_name = if split {
                format!("{stem}_part_{}.mp4", index + 1)
            } else {
                format!("{stem}_edited.mp4")
            };
            let final_path = export_dir.join(file_name);
            let part_workspace = workspace.join(format!("part_{index}"));
            fs::create_dir_all(&part_workspace)
                .map_err(|e| format!("Не удалось создать временную папку части: {e}"))?;
            let footer_bottom = if has_footer {
                if settings.banner_mode == BannerMode::CenterPause {
                    1922.0
                } else {
                    footer_bottom_y(banner_dimensions)
                }
            } else {
                1922.0
            };
            let zalipalka_overlay = if settings.zalipalki.enabled {
                let run_plan = plan_zalipalka_runs(part_duration, &settings.zalipalki.runs);
                let run_specs: Vec<_> = run_plan
                    .iter()
                    .enumerate()
                    .map(|(run_index, (_, seconds))| {
                        let mut run = settings
                            .zalipalki
                            .runs
                            .get(run_index)
                            .or_else(|| settings.zalipalki.runs.last())
                            .cloned()
                            .unwrap_or_default();
                        run.seed = zalipalki::run_seed(run.kind, selected_part, run_index);
                        zalipalki::export::RunSpec {
                            kind: run.kind,
                            params: run.params,
                            palette: run.palette,
                            seed: run.seed,
                            seconds: *seconds,
                        }
                    })
                    .collect();
                log(
                    tx,
                    format!(
                        "Фрагмент {part_number}/{count}: рисую залипалку, запусков: {}…",
                        run_specs.len()
                    ),
                );
                let path = part_workspace.join("zalipalka.mp4");
                zalipalki::export::render_clip_runs(
                    &path,
                    &run_specs,
                    ZALIPALKA_OUTPUT_SIZE,
                    ZALIPALKA_FPS,
                    &mut |fraction: f32| {
                        progress.report(
                            render_share
                                * (part_base + part_span * 0.35 * fraction.clamp(0.0, 1.0)),
                        );
                    },
                )?;
                Some(path)
            } else {
                None
            };
            let overlay_share = if zalipalka_overlay.is_some() {
                0.35
            } else {
                0.0
            };

            let job = PartRenderJob {
                input: &working_input,
                output: &final_path,
                workspace: &part_workspace,
                segment: if split {
                    Some((start, part_duration))
                } else {
                    None
                },
                part_duration,
                source_size,
                audio,
                settings,
                cues: &clipped_cues,
                censor_ranges: &censor_ranges,
                font_path: &font_path,
                footer_bottom,
                banner,
                banner_duration,
                banner_size: banner_dimensions,
                banner_audio,
                zalipalka: zalipalka_overlay.as_deref(),
            };
            let render_result = render_part(&job, &mut |fraction: f32| {
                progress.report(
                    render_share
                        * (part_base
                            + part_span
                                * (overlay_share
                                    + (1.0 - overlay_share) * fraction.clamp(0.0, 1.0))),
                );
            });
            let _ = fs::remove_dir_all(&part_workspace);
            render_result?;
            if let Some(preview_path) = selected_preview_path(&settings.publication) {
                log(
                    tx,
                    format!("Встраиваю превью в ролик: {}…", preview_path.display()),
                );
                // Горизонтальная картинка превью получает выбранный фон и
                // становится вертикальной обложкой.
                let cover_path = workspace.join(format!(
                    "embed-cover-{}.jpg",
                    PREVIEW_JOB_SEQ.fetch_add(1, Ordering::Relaxed)
                ));
                let cover_source = match compose_cover(
                    &preview_path,
                    settings.publication.preview_background,
                    &cover_path,
                ) {
                    Ok(()) => cover_path.clone(),
                    Err(_) => preview_path.clone(),
                };
                let embedded = embed_preview_in_video(&final_path, &cover_source);
                let _ = fs::remove_file(&cover_path);
                match embedded {
                    Ok(()) => log(tx, "Превью встроено в файл видео.".to_owned()),
                    Err(error) => log(
                        tx,
                        format!("Не удалось встроить превью в видео, продолжаю без него: {error}"),
                    ),
                }
            }
            progress.report(render_share * (part_base + part_span));
            log(tx, format!("Сохранено: {}", final_path.display()));
            rendered_paths.push(final_path);
        }
        progress.report(render_share);
        let mut completed = 0usize;
        let mut upload_error: Option<String> = None;
        for (index, path) in rendered_paths.iter().enumerate() {
            let Some(plan) = part_plans.get(index) else {
                continue;
            };
            for target in &plan.targets {
                completed += 1;
                let file_name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("video");
                let account_label = if target.account_name.trim().is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", target.account_name.trim())
                };
                log(
                    tx,
                    format!(
                        "Публикация {completed}/{upload_total}: {}{account_label} — {file_name}…",
                        target.platform.label()
                    ),
                );
                // Сбой одной загрузки не отменяет публикацию в остальные
                // выбранные аккаунты: пробуем все по очереди, а ошибку
                // возвращаем в конце.
                match run_uploader(target.platform, path, target, tx) {
                    Ok(()) => log(
                        tx,
                        format!(
                            "Публикация {completed}/{upload_total}: {}{account_label} завершена.",
                            target.platform.label()
                        ),
                    ),
                    Err(error) => {
                        log(
                            tx,
                            format!(
                                "Публикация {completed}/{upload_total}: {}{account_label} не удалась: {error}",
                                target.platform.label()
                            ),
                        );
                        if upload_error.is_none() {
                            upload_error = Some(error);
                        }
                    }
                }
                progress.report(render_share * (1.0 + completed as f32));
            }
            for target in &plan.telegram {
                completed += 1;
                let file_name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("video");
                log(
                    tx,
                    format!(
                        "Публикация {completed}/{upload_total}: Telegram [{}] — {file_name}…",
                        target.chat_id
                    ),
                );
                match run_telegram_send(path, target, tx) {
                    Ok(()) => log(
                        tx,
                        format!(
                            "Публикация {completed}/{upload_total}: Telegram [{}] завершена.",
                            target.chat_id
                        ),
                    ),
                    Err(error) => {
                        log(
                            tx,
                            format!(
                                "Публикация {completed}/{upload_total}: Telegram [{}] не удалась: {error}",
                                target.chat_id
                            ),
                        );
                        if upload_error.is_none() {
                            upload_error = Some(error);
                        }
                    }
                }
                progress.report(render_share * (1.0 + completed as f32));
            }
        }
        if let Some(error) = upload_error {
            return Err(error);
        }
        if upload_total > 0 {
            log(tx, "Публикация завершена.".to_owned());
        }
        Ok(export_dir.clone())
    })();

    if config.temp_output {
        match fs::remove_dir_all(&config.output) {
            Ok(()) => {
                log(tx, "Временная папка публикации удалена.".to_owned());
                let _ = fs::remove_dir(publish_temp_root());
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let _ = fs::remove_dir(publish_temp_root());
            }
            Err(error) => log(
                tx,
                format!("Не удалось удалить временную папку публикации: {error}"),
            ),
        }
    }

    result
}

struct PartRenderJob<'a> {
    input: &'a Path,
    output: &'a Path,
    workspace: &'a Path,
    segment: Option<(f64, f64)>,
    part_duration: f64,
    source_size: (usize, usize),
    audio: bool,
    settings: &'a PartSettings,
    cues: &'a [SubtitleCue],
    /// Интервалы (в секундах от начала части), где звук приглушается.
    censor_ranges: &'a [(f64, f64)],
    font_path: &'a Path,
    footer_bottom: f64,
    banner: Option<&'a Path>,
    banner_duration: Option<f64>,
    banner_size: Option<(usize, usize)>,
    banner_audio: bool,
    zalipalka: Option<&'a Path>,
}

/// Удаляет вырезанные интервалы из исходника, склеивая оставшиеся куски в
/// один файл. Звук сохраняется, если он есть в исходнике.
fn remove_cut_ranges(
    input: &Path,
    cuts: &[CutRange],
    output: &Path,
    audio: bool,
    on_progress: &mut dyn FnMut(f32),
) -> Result<(), String> {
    let duration = probe_duration(input)?;
    let kept = kept_ranges(duration, cuts);
    if kept.is_empty() {
        return Err("После вырезания не осталось видео.".to_owned());
    }
    let mut graph = String::new();
    for (index, (start, end)) in kept.iter().enumerate() {
        graph.push_str(&format!(
            "[0:v]trim=start={start:.3}:end={end:.3},setpts=PTS-STARTPTS[v{index}];"
        ));
        if audio {
            graph.push_str(&format!(
                "[0:a]atrim=start={start:.3}:end={end:.3},asetpts=PTS-STARTPTS[a{index}];"
            ));
        }
    }
    let mut labels = String::new();
    for index in 0..kept.len() {
        labels.push_str(&format!("[v{index}]"));
        if audio {
            labels.push_str(&format!("[a{index}]"));
        }
    }
    if audio {
        graph.push_str(&format!("{labels}concat=n={}:v=1:a=1[v][a];", kept.len()));
    } else {
        graph.push_str(&format!("{labels}concat=n={}:v=1:a=0[v];", kept.len()));
    }

    let mut command = hidden_command("ffmpeg");
    command.args(["-y", "-v", "error", "-i"]).arg(input).args([
        "-filter_complex",
        &graph,
        "-map",
        "[v]",
    ]);
    if audio {
        command.args(["-map", "[a]", "-c:a", "aac"]);
    } else {
        command.arg("-an");
    }
    command
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "fast",
            "-crf",
            "23",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(output);
    let expected_duration: f64 = kept.iter().map(|(start, end)| end - start).sum();
    run_command_with_progress(
        &mut command,
        "Удаление вырезанных фрагментов",
        expected_duration,
        on_progress,
    )?;
    if fs::metadata(output).map(|meta| meta.len()).unwrap_or(0) == 0 {
        let _ = fs::remove_file(output);
        return Err("FFmpeg не создал очищенный исходник.".to_owned());
    }
    Ok(())
}

/// Собирает фильтр фона/формата кадра до метки `[v0]`. Вертикальные видео
/// всегда заполняют кадр целиком, горизонтальные — по выбранному режиму.
fn background_filter(
    background: BackgroundMode,
    source_width: usize,
    source_height: usize,
) -> String {
    let source_width = source_width.max(2);
    let source_height = source_height.max(2);
    let fill = "[0:v]scale=1080:1920:force_original_aspect_ratio=increase,\
                crop=1080:1920,setsar=1[v0];";
    if source_width < source_height {
        return fill.to_owned();
    }
    let foreground_height =
        ((1080.0 * source_height as f64 / source_width as f64).round() as usize).clamp(2, 1920) / 2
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
                 [top][main][bottom]vstack=inputs=3,setsar=1[v0];"
            )
        }
        BackgroundMode::Black => format!(
            "color=c=black:s=1080x1920:r=30[bg];\
             [0:v]scale=1080:{foreground_height}:force_original_aspect_ratio=decrease[fg];\
             [bg][fg]overlay=(W-w)/2:(H-h)/2:shortest=1,setsar=1[v0];"
        ),
        BackgroundMode::Fullscreen => fill.to_owned(),
    }
}

/// Суффикс фильтра для баннера: при включённом удалении зелёный цвет
/// становится прозрачным, чтобы под баннером было видно видео.
fn banner_green_key_suffix(remove_green: bool) -> &'static str {
    if remove_green {
        ",format=rgba,colorkey=0x00FF00:0.35:0.10"
    } else {
        ""
    }
}

/// Убирает зелёный фон с кадра баннера для превью (тот же принцип, что и
/// `colorkey` в FFmpeg).
fn key_green_screen(rgba: &[u8]) -> Vec<u8> {
    let mut keyed = rgba.to_vec();
    for pixel in keyed.chunks_exact_mut(4) {
        let red = pixel[0] as i32;
        let green = pixel[1] as i32;
        let blue = pixel[2] as i32;
        if green >= 70 && green - red.max(blue) >= 35 {
            pixel[3] = 0;
        }
    }
    keyed
}

fn render_part(job: &PartRenderJob<'_>, on_progress: &mut dyn FnMut(f32)) -> Result<(), String> {
    let settings = job.settings;
    let speed = settings.speed;
    let has_speed = (speed - 1.0).abs() > 0.01;
    let expected_duration = if has_speed {
        job.part_duration / speed as f64
    } else {
        job.part_duration
    };
    let font_path = escape_filter_path(job.font_path);
    let color = color_to_ffmpeg(settings.text_color);
    let border_color = color_to_ffmpeg(settings.text_outline_color);
    let border_width = if settings.text_outline { "3" } else { "0" };
    let subtitle_color = color_to_ffmpeg(settings.subtitle_color);
    let subtitle_outline_color = color_to_ffmpeg(settings.subtitle_outline_color);
    let subtitle_outline_width = if settings.subtitle_outline { "3" } else { "0" };
    let censor_filter = censor_volume_filter(job.censor_ranges);

    let (source_width, source_height) = job.source_size;
    let source_width = source_width.max(2);
    let source_height = source_height.max(2);
    let zalipalka_input = job.zalipalka.map(|_| 1_usize);
    let banner_input = job.banner.map(|_| {
        if job.zalipalka.is_some() {
            2_usize
        } else {
            1_usize
        }
    });
    let banner_audio_input = if job.banner_audio { banner_input } else { None };
    // Момент появления баннера «один раз по центру» и его длительность.
    let banner_pause = banner_input
        .filter(|_| settings.banner_mode == BannerMode::CenterPause)
        .map(|_| {
            let shown = job
                .banner_duration
                .unwrap_or(BANNER_IMAGE_DISPLAY_SECS)
                .clamp(0.2, BANNER_PAUSE_MAX_SECS);
            let start = (expected_duration * 0.5).clamp(0.05, (expected_duration - 0.05).max(0.05));
            (start, shown)
        });
    let expected_output = expected_duration + banner_pause.map(|(_, shown)| shown).unwrap_or(0.0);
    let banner_key = banner_green_key_suffix(settings.banner_remove_green);
    let mut graph = background_filter(settings.background, source_width, source_height);

    let mut current = "v0";
    if let Some(index) = zalipalka_input {
        let x = (1080 - ZALIPALKA_OUTPUT_SIZE) / 2;
        let y = (1920.0 - ZALIPALKA_OUTPUT_SIZE as f64 - ZALIPALKA_OUTPUT_BOTTOM_MARGIN)
            .round()
            .max(0.0) as u32;
        graph.push_str(&format!(
            "[{index}:v]scale={ZALIPALKA_OUTPUT_SIZE}:{ZALIPALKA_OUTPUT_SIZE},setsar=1,format=rgba,\
             geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':\
            a='255*if(gt(sqrt(pow(max(abs(X-(W-1)/2)-((W-1)/2-{radius})\\,0)\\,2)+\
            pow(max(abs(Y-(H-1)/2)-((H-1)/2-{radius})\\,0)\\,2))\\,{radius})\\,0\\,1)'[zalip];\
             [{current}][zalip]overlay={x}:{y}:eof_action=pass[vz];"
            ,
            radius = ZALIPALKA_CORNER_RADIUS as u32,
        ));
        current = "vz";
    }

    let mut text_filters = Vec::new();
    if !settings.header.is_empty() {
        push_header_filters(
            &mut text_filters,
            &settings.header,
            &font_path,
            &color,
            &border_color,
            border_width,
            job.workspace,
        )?;
    }
    if !settings.footer.is_empty() {
        push_footer_filters(
            &mut text_filters,
            &settings.footer,
            &font_path,
            &color,
            &border_color,
            border_width,
            job.footer_bottom,
            job.workspace,
        )?;
    }
    if !settings.center.is_empty() {
        push_center_filters(
            &mut text_filters,
            &settings.center,
            &font_path,
            &color,
            &border_color,
            border_width,
            job.workspace,
        )?;
    }
    if !job.cues.is_empty() {
        push_subtitle_filters(
            &mut text_filters,
            job.cues,
            &font_path,
            &subtitle_color,
            &subtitle_outline_color,
            subtitle_outline_width,
            job.workspace,
        )?;
    }

    if !text_filters.is_empty() {
        graph.push_str(&format!("[{current}]{}[v1];", text_filters.join(",")));
        current = "v1";
    }
    let mut speed_applied = false;
    if let Some(index) = banner_input {
        if let Some((start, shown)) = banner_pause {
            // Пауза: замораживаем кадр в середине, показываем баннер по центру,
            // затем продолжаем видео. Скорость применяется до вставки паузы.
            if has_speed {
                graph.push_str(&format!("[{current}]setpts=PTS/{speed}[vsp];"));
                current = "vsp";
                speed_applied = true;
            }
            let end = start + shown;
            let (banner_width, banner_height) =
                fitted_banner_output_size(job.banner_size.unwrap_or((1080, 1920)));
            graph.push_str(&format!(
                "[{current}]split=2[pause_a][pause_b];\
                 [pause_a]trim=start=0:end={start:.3},setpts=PTS-STARTPTS,\
                 tpad=stop_mode=clone:stop_duration={shown:.3}[pause_hold];\
                 [pause_b]trim=start={start:.3},setpts=PTS-STARTPTS[pause_rest];\
                 [pause_hold][pause_rest]concat=n=2:v=1:a=0[pause_joined];\
                 [pause_joined]boxblur=5:10:enable='between(t,{start:.3},{end:.3})'[pause_blurred];\
                 [{index}:v]scale={banner_width}:{banner_height},setsar=1{banner_key},\
                 setpts=PTS-STARTPTS+{start:.3}/TB[pause_banner];\
                 [pause_blurred][pause_banner]overlay=(main_w-overlay_w)/2:(main_h-overlay_h)/2:\
                 eof_action=pass:enable='between(t,{start:.3},{end:.3})'[v2];"
            ));
        } else {
            graph.push_str(&format!(
                "[{index}:v]scale=w='min(iw,1080)':h='min(ih,1920)':force_original_aspect_ratio=decrease:force_divisible_by=2{banner_key}[banner];\
                 [{current}][banner]overlay=(main_w-overlay_w)/2:main_h-overlay_h:shortest=1[v2];"
            ));
        }
        current = "v2";
    }
    if has_speed && !speed_applied {
        graph.push_str(&format!("[{current}]setpts=PTS/{speed}[v];"));
        current = "v";
    }
    if current != "v" {
        graph.push_str(&format!("[{current}]null[v];"));
    }
    let main_audio_label = if banner_audio_input.is_some() {
        "a_main"
    } else {
        "a"
    };
    if job.audio {
        if let Some((start, shown)) = banner_pause {
            if has_speed {
                graph.push_str(&format!("[0:a]{censor_filter}atempo={speed}[abase];"));
            } else {
                graph.push_str(&format!("[0:a]{censor_filter}anull[abase];"));
            }
            graph.push_str(&format!(
                "[abase]asplit=2[audio_a][audio_b];\
                 [audio_a]atrim=start=0:end={start:.3},asetpts=PTS-STARTPTS,\
                 apad=pad_dur={shown:.3}[audio_hold];\
                 [audio_b]atrim=start={start:.3},asetpts=PTS-STARTPTS[audio_rest];\
                 [audio_hold][audio_rest]concat=n=2:v=0:a=1[{main_audio_label}];"
            ));
        } else if has_speed {
            graph.push_str(&format!(
                "[0:a]{censor_filter}atempo={speed}[{main_audio_label}];"
            ));
        } else {
            graph.push_str(&format!("[0:a]{censor_filter}anull[{main_audio_label}];"));
        }
    } else if banner_audio_input.is_some() {
        graph.push_str(&format!(
            "anullsrc=r=48000:cl=stereo,atrim=duration={expected_output:.3},\
             asetpts=PTS-STARTPTS[{main_audio_label}];"
        ));
    }

    if let Some(index) = banner_audio_input {
        // Звук баннера звучит в обоих режимах: внизу — в цикле вместе с видео,
        // по центру — один раз во время паузы.
        if let Some((start, shown)) = banner_pause {
            // Сдвигаем звук баннера к моменту появления через adelay, чтобы он
            // не начинал играть с начала ролика.
            let delay_ms = (start * 1000.0).round().max(0.0) as u64;
            graph.push_str(&format!(
                "[{index}:a]atrim=start=0:end={shown:.3},asetpts=PTS-STARTPTS,\
                 aresample=48000,aformat=channel_layouts=stereo,\
                 adelay={delay_ms}:all=1[banner_a];"
            ));
        } else {
            let tempo = if has_speed {
                format!("atempo={speed},")
            } else {
                String::new()
            };
            graph.push_str(&format!(
                "[{index}:a]{tempo}asetpts=PTS-STARTPTS,\
                 aresample=48000,aformat=channel_layouts=stereo[banner_a];"
            ));
        }
        graph.push_str(&format!(
            "[{main_audio_label}]aresample=48000,aformat=channel_layouts=stereo[main_a];\
             [main_a][banner_a]amix=inputs=2:duration=first:dropout_transition=0:normalize=0[a];"
        ));
    }

    let mut command = hidden_command("ffmpeg");
    command.arg("-y");
    if let Some((start, _)) = job.segment {
        command.args(["-ss", &format!("{start:.3}")]);
    }
    command.arg("-i").arg(job.input);
    if let Some(zalipalka) = job.zalipalka {
        command.arg("-i").arg(zalipalka);
    }
    if let Some(banner) = job.banner {
        command.args(["-stream_loop", "-1", "-i"]).arg(banner);
    }
    if job.segment.is_some() {
        command.args(["-t", &format!("{expected_output:.3}")]);
    }
    command.args(["-filter_complex", &graph, "-map", "[v]"]);
    if job.audio || job.banner_audio {
        command.args(["-map", "[a]", "-c:a", "aac"]);
    } else {
        command.arg("-an");
    }
    command
        .args([
            "-c:v", "libx264", "-preset", "fast", "-crf", "23", "-pix_fmt", "yuv420p",
        ])
        .args(["-movflags", "+faststart"])
        .arg(job.output);
    run_command_with_progress(&mut command, "Рендер части", expected_output, on_progress)
}

fn push_header_filters(
    filters: &mut Vec<String>,
    header: &str,
    font_path: &str,
    color: &str,
    border_color: &str,
    border_width: &str,
    workspace: &Path,
) -> Result<(), String> {
    let header_lines = wrap_preview_text(header, PREVIEW_TEXT_LINE_LIMIT, HEADER_TEXT_LIMIT);
    for (line_index, line) in header_lines.iter().enumerate() {
        let text_path = workspace.join(format!("header_{line_index}.txt"));
        fs::write(&text_path, line)
            .map_err(|error| format!("Не удалось подготовить текст заголовка: {error}"))?;
        filters.push(format!(
            "drawtext=fontfile='{font_path}':textfile='{}':expansion=none:fontcolor={color}:fontsize=72:x=(w-text_w)/2:y=h*0.06+{line_index}*86.4:borderw={border_width}:bordercolor={border_color}",
            escape_filter_path(&text_path)
        ));
    }
    Ok(())
}

/// Надпись по центру кадра: блок строк центрируется и по горизонтали,
/// и по вертикали.
fn push_center_filters(
    filters: &mut Vec<String>,
    center: &str,
    font_path: &str,
    color: &str,
    border_color: &str,
    border_width: &str,
    workspace: &Path,
) -> Result<(), String> {
    let lines = wrap_preview_text(center, PREVIEW_TEXT_LINE_LIMIT, CENTER_TEXT_LIMIT);
    let half = (lines.len() as f64 - 1.0) * 0.5;
    for (line_index, line) in lines.iter().enumerate() {
        let text_path = workspace.join(format!("center_{line_index}.txt"));
        fs::write(&text_path, line)
            .map_err(|error| format!("Не удалось подготовить надпись по центру: {error}"))?;
        filters.push(format!(
            "drawtext=fontfile='{font_path}':textfile='{}':expansion=none:fontcolor={color}:fontsize=72:x=(w-text_w)/2:y=(h-text_h)/2+({line_index}-{half:.1})*86.4:borderw={border_width}:bordercolor={border_color}",
            escape_filter_path(&text_path)
        ));
    }
    Ok(())
}

fn push_footer_filters(
    filters: &mut Vec<String>,
    footer: &str,
    font_path: &str,
    color: &str,
    border_color: &str,
    border_width: &str,
    footer_bottom: f64,
    workspace: &Path,
) -> Result<(), String> {
    let footer_lines = wrap_preview_text(footer, PREVIEW_TEXT_LINE_LIMIT, FOOTER_TEXT_LIMIT);
    for (line_index, line) in footer_lines.iter().enumerate() {
        let text_path = workspace.join(format!("footer_{line_index}.txt"));
        fs::write(&text_path, line)
            .map_err(|error| format!("Не удалось подготовить текст подвала: {error}"))?;
        let lines_below = footer_lines.len() - line_index - 1;
        filters.push(format!(
            "drawtext=fontfile='{font_path}':textfile='{}':expansion=none:fontcolor={color}:fontsize=56:x=(w-text_w)/2:y=h*{:.6}-text_h-2-{lines_below}*67.2:borderw={border_width}:bordercolor={border_color}",
            escape_filter_path(&text_path),
            footer_bottom / 1920.0
        ));
    }
    Ok(())
}

fn push_subtitle_filters(
    filters: &mut Vec<String>,
    cues: &[SubtitleCue],
    font_path: &str,
    color: &str,
    outline_color: &str,
    outline_width: &str,
    workspace: &Path,
) -> Result<(), String> {
    for (cue_index, cue) in cues.iter().enumerate() {
        for (line_index, line) in wrap_subtitle_text(&cue.text).iter().enumerate() {
            let text_path = workspace.join(format!("subtitle_{cue_index}_{line_index}.txt"));
            fs::write(&text_path, line)
                .map_err(|error| format!("Не удалось подготовить текст субтитров: {error}"))?;
            filters.push(format!(
                "drawtext=fontfile='{font_path}':textfile='{}':expansion=none:fontcolor={color}:fontsize=40:x=(w-text_w)/2:y={:.1}:y_align=baseline:borderw={outline_width}:bordercolor={outline_color}:enable='between(t,{:.3},{:.3})'",
                escape_filter_path(&text_path),
                subtitle_line_baseline(SUBTITLE_TOP_Y, line_index),
                cue.start,
                cue.end
            ));
        }
    }
    Ok(())
}

fn clip_cues(cues: &[SubtitleCue], offset: f64, duration: f64) -> Vec<SubtitleCue> {
    let part_end = offset + duration;
    cues.iter()
        .filter_map(|cue| {
            if cue.end <= offset || cue.start >= part_end {
                return None;
            }
            let start = (cue.start - offset).max(0.0);
            let end = (cue.end - offset).min(duration);
            (end > start).then(|| SubtitleCue {
                start,
                end,
                text: cue.text.clone(),
            })
        })
        .collect()
}

/// Разбивает реплику на слова. Если в реплике несколько слов (SRT без
/// пословных меток), делит её время пропорционально длине слов.
fn cue_words(cue: &SubtitleCue) -> Vec<SubtitleCue> {
    let words: Vec<&str> = cue.text.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let weights: Vec<f64> = words
        .iter()
        .map(|word| word.chars().count().max(1) as f64)
        .collect();
    let total: f64 = weights.iter().sum();
    let span = (cue.end - cue.start).max(0.0);
    let mut elapsed = 0.0;
    let mut result = Vec::with_capacity(words.len());
    for (word, weight) in words.into_iter().zip(weights) {
        let start = cue.start + span * (elapsed / total);
        elapsed += weight;
        let end = cue.start + span * (elapsed / total);
        if end > start {
            result.push(SubtitleCue {
                start,
                end,
                text: word.to_owned(),
            });
        }
    }
    result
}

/// Все слова субтитров отдельными репликами — для показа и цензуры.
fn word_level_cues(cues: &[SubtitleCue]) -> Vec<SubtitleCue> {
    cues.iter().flat_map(cue_words).collect()
}

/// Интервалы мата (с объединением соседних), чтобы приглушить звук.
fn profanity_ranges(cues: &[SubtitleCue], bad_words: &censor::BadWords) -> Vec<(f64, f64)> {
    // Слова приходят с реальными метками Whisper, но небольшой запас нужен,
    // чтобы мат не проскочил на границе интервала.
    const PADDING: f64 = 0.06;
    let mut ranges: Vec<(f64, f64)> = cues
        .iter()
        .filter(|cue| bad_words.is_profane(&cue.text))
        .map(|cue| ((cue.start - PADDING).max(0.0), cue.end + PADDING))
        .collect();
    ranges.sort_by(|left, right| left.0.total_cmp(&right.0));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 + 0.05 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

/// Фильтр FFmpeg, который держит громкость на нуле в заданных интервалах.
/// Интервалы заданы в секундах от начала части до ускорения, поэтому фильтр
/// ставится перед `atempo`.
fn censor_volume_filter(ranges: &[(f64, f64)]) -> String {
    if ranges.is_empty() {
        return String::new();
    }
    let expression = ranges
        .iter()
        .map(|(start, end)| format!("between(t,{start:.3},{end:.3})"))
        .collect::<Vec<_>>()
        .join("+");
    format!("volume=volume=0:enable='{expression}',")
}

fn probe_duration(input: &Path) -> Result<f64, String> {
    let output = hidden_command("ffprobe")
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
    let output = hidden_command("ffprobe")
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

fn subtitle_line_baseline(subtitle_top: f64, line_index: usize) -> f64 {
    subtitle_top + SUBTITLE_BASELINE_OFFSET + line_index as f64 * SUBTITLE_LINE_HEIGHT
}

/// Загружает субтитры ролика из выбранного источника: извлекает их моделью
/// Whisper или GigaAM v2 либо читает пользовательский файл `.srt`/`.ass`/`.ssa`.
/// Вызывается один раз в фоне при выборе источника в карточке «Медиафайлы»;
/// результат кэшируется до конца сессии.
fn load_subtitles(
    request: &SubtitleRequest,
    tx: &Sender<WorkerMessage>,
) -> Result<Vec<SubtitleCue>, String> {
    match request {
        SubtitleRequest::Whisper { model, .. } => load_extracted_subtitles(
            request,
            tx,
            format!("Распознавание речи через Whisper: модель {model}…"),
            |input, transcript, tx| transcribe(input, transcript, model, tx),
        ),
        SubtitleRequest::GigaAm { model, .. } => load_extracted_subtitles(
            request,
            tx,
            format!("Распознавание речи через GigaAM: модель {model}…"),
            |input, transcript, tx| transcribe_gigaam(input, transcript, model, tx),
        ),
        SubtitleRequest::File { input, file } => {
            if !input.is_file() {
                return Err(format!("Видео не найдено: {}", input.display()));
            }
            let cues = read_subtitle_cues(file)?;
            if cues.is_empty() {
                return Err(format!(
                    "Файл субтитров не содержит реплик: {}",
                    file.display()
                ));
            }
            Ok(cues)
        }
    }
}

/// Извлекает субтитры выбранной моделью во временную папку и сохраняет
/// результат рядом с видео. Готовый файл переиспользуется, в том числе
/// после ручного редактирования.
fn load_extracted_subtitles(
    request: &SubtitleRequest,
    tx: &Sender<WorkerMessage>,
    start_message: String,
    transcribe: impl FnOnce(&Path, &Path, &Sender<WorkerMessage>) -> Result<PathBuf, String>,
) -> Result<Vec<SubtitleCue>, String> {
    let input = request.input();
    if !input.is_file() {
        return Err(format!("Видео не найдено: {}", input.display()));
    }
    let output = request.output_path();
    if output.is_file() {
        if let Ok(cues) = read_subtitle_cues(&output) {
            if !cues.is_empty() {
                log(
                    tx,
                    format!(
                        "Использую сохранённые субтитры: {} ({} реплик).",
                        output.display(),
                        cues.len()
                    ),
                );
                return Ok(cues);
            }
        }
    }
    log(tx, start_message);
    let workspace = TempWorkspace::create("subtitles")?;
    let transcript = workspace.join("transcript.srt");
    let result = transcribe(input, &transcript, tx)
        .and_then(|transcript_path| {
            fs::copy(&transcript_path, &output).map_err(|error| {
                format!(
                    "Не удалось сохранить субтитры {}: {error}",
                    output.display()
                )
            })?;
            Ok(())
        })
        .and_then(|()| read_subtitle_cues(&output))
        .and_then(|cues| {
            if cues.is_empty() {
                Err(
                    "Распознавание речи не нашло реплик — субтитры и цензура недоступны."
                        .to_owned(),
                )
            } else {
                log(
                    tx,
                    format!(
                        "Субтитры сохранены: {} ({} реплик).",
                        output.display(),
                        cues.len()
                    ),
                );
                Ok(cues)
            }
        });
    result
}

fn read_subtitle_cues(subtitle: &Path) -> Result<Vec<SubtitleCue>, String> {
    let content = fs::read_to_string(subtitle).map_err(|error| {
        format!(
            "Не удалось прочитать субтитры {}: {error}",
            subtitle.display()
        )
    })?;
    let extension = subtitle
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    match extension.as_str() {
        "srt" => Ok(parse_srt_cues(&content)),
        "ass" | "ssa" => Ok(parse_ass_cues(&content)),
        _ => Err(format!("Неподдерживаемый формат субтитров: {extension}")),
    }
}

fn parse_srt_cues(content: &str) -> Vec<SubtitleCue> {
    let normalized = content.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    normalized
        .split("\n\n")
        .filter_map(|block| {
            let lines = block.lines().collect::<Vec<_>>();
            let timing_index = lines.iter().position(|line| line.contains("-->"))?;
            let (start, end) = parse_srt_range(lines[timing_index])?;
            let text = strip_subtitle_markup(&lines[timing_index + 1..].join("\n"));
            (!text.trim().is_empty() && end > start).then_some(SubtitleCue { start, end, text })
        })
        .collect()
}

fn parse_ass_cues(content: &str) -> Vec<SubtitleCue> {
    content
        .lines()
        .filter_map(|line| {
            let dialogue = line.strip_prefix("Dialogue:")?.trim_start();
            let fields = dialogue.splitn(10, ',').collect::<Vec<_>>();
            if fields.len() != 10 {
                return None;
            }
            let start = parse_ass_time(fields[1])?;
            let end = parse_ass_time(fields[2])?;
            let text = strip_subtitle_markup(fields[9])
                .replace("\\N", "\n")
                .replace("\\n", "\n")
                .replace("\\h", " ");
            (!text.trim().is_empty() && end > start).then_some(SubtitleCue { start, end, text })
        })
        .collect()
}

fn strip_subtitle_markup(text: &str) -> String {
    let mut plain_text = String::with_capacity(text.len());
    let mut in_ass_override = false;
    let mut in_html_tag = false;
    for character in text.chars() {
        match character {
            '{' if !in_html_tag => in_ass_override = true,
            '}' if in_ass_override => in_ass_override = false,
            '<' if !in_ass_override => in_html_tag = true,
            '>' if in_html_tag => in_html_tag = false,
            _ if !in_ass_override && !in_html_tag => plain_text.push(character),
            _ => {}
        }
    }
    plain_text
}

fn wrap_subtitle_text(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_length = 0;

    for paragraph in text.lines() {
        for word in paragraph.split_whitespace() {
            let word_length = word.chars().count();
            if word_length > SUBTITLE_MAX_LINE {
                if !current.is_empty() {
                    lines.push(std::mem::take(&mut current));
                }

                let characters = word.chars().collect::<Vec<_>>();
                for chunk in characters.chunks(SUBTITLE_WRAP_TARGET) {
                    lines.push(chunk.iter().collect());
                }
                continue;
            }

            if current.is_empty() {
                current.push_str(word);
                current_length = word_length;
                continue;
            }

            let combined_length = current_length + 1 + word_length;
            if combined_length <= SUBTITLE_MAX_LINE {
                current.push(' ');
                current.push_str(word);
                current_length = combined_length;
            } else {
                lines.push(std::mem::take(&mut current));
                current.push_str(word);
                current_length = word_length;
            }
        }

        if !current.is_empty() {
            lines.push(std::mem::take(&mut current));
        }
    }

    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

fn color_to_ffmpeg(color: Color32) -> String {
    let [red, green, blue, alpha] = color.to_srgba_unmultiplied();
    format!(
        "0x{red:02X}{green:02X}{blue:02X}@{:.3}",
        alpha as f32 / 255.0
    )
}

fn transcribe(
    input: &Path,
    output: &Path,
    whisper_model: &str,
    tx: &Sender<WorkerMessage>,
) -> Result<PathBuf, String> {
    let script = transcription_script_path("transcribe.py")?;
    let models_dir = models_directory()?;
    let mut command = hidden_command("python");
    command
        .arg(script)
        .arg(input)
        .arg(output)
        .arg("--model")
        .arg(whisper_model)
        .arg("--download-root")
        .arg(&models_dir);
    run_transcription_command(
        command,
        output,
        "Распознавание речи Whisper через Python",
        tx,
    )
}

fn transcribe_gigaam(
    input: &Path,
    output: &Path,
    gigaam_model: &str,
    tx: &Sender<WorkerMessage>,
) -> Result<PathBuf, String> {
    let script = transcription_script_path("transcribe_gigaam.py")?;
    let models_dir = models_directory()?;
    let mut command = hidden_command("python");
    command
        .arg(script)
        .arg(input)
        .arg(output)
        .arg("--model")
        .arg(gigaam_model)
        .arg("--download-root")
        .arg(&models_dir);
    run_transcription_command(
        command,
        output,
        "Распознавание речи GigaAM через Python",
        tx,
    )
}

fn run_transcription_command(
    mut command: std::process::Command,
    output: &Path,
    label: &str,
    tx: &Sender<WorkerMessage>,
) -> Result<PathBuf, String> {
    command.stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("{label}: не удалось запустить команду: {error}"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| format!("{label}: не удалось читать ошибки Python"))?;
    let stderr_thread = thread::spawn(move || {
        let mut buffer = String::new();
        let mut reader = BufReader::new(stderr);
        let _ = reader.read_to_string(&mut buffer);
        buffer
    });

    let started = Instant::now();
    let mut next_heartbeat = 30_u64;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let elapsed = started.elapsed().as_secs();
                if elapsed >= next_heartbeat {
                    log(tx, format!("Распознавание речи идёт: {elapsed} сек…"));
                    next_heartbeat = elapsed + 30;
                }
                thread::sleep(Duration::from_millis(500));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{label}: {error}"));
            }
        }
    };
    let stderr = stderr_thread.join().unwrap_or_default();
    if !status.success() {
        return Err(format!("{label}: {}", tail(&stderr, 1800)));
    }
    if !output.is_file() {
        return Err(format!(
            "Python-скрипт не создал файл субтитров: {}",
            output.display()
        ));
    }
    Ok(output.to_path_buf())
}

fn transcription_script_path(script_name: &str) -> Result<PathBuf, String> {
    let executable = std::env::current_exe()
        .map_err(|error| format!("Не удалось определить путь приложения: {error}"))?;
    let executable_script = executable
        .parent()
        .ok_or_else(|| "Не удалось определить папку приложения".to_owned())?
        .join("scripts")
        .join(script_name);
    if executable_script.is_file() {
        return Ok(executable_script);
    }

    let source_script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("scripts")
        .join(script_name);
    if source_script.is_file() {
        return Ok(source_script);
    }
    Err(format!(
        "Не найден scripts\\{script_name} (положите папку scripts рядом с приложением)"
    ))
}

/// Папка для моделей Whisper: `models` в корне проекта, а у собранного
/// приложения — рядом с исполняемым файлом.
fn models_directory() -> Result<PathBuf, String> {
    let mut base = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    if let Some(project) = base
        .ancestors()
        .find(|path| path.join("Cargo.toml").is_file())
        .map(Path::to_path_buf)
    {
        base = project;
    }
    Ok(base.join("models"))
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

fn background_label(background: BackgroundMode) -> &'static str {
    match background {
        BackgroundMode::Blur => "размытие",
        BackgroundMode::Black => "чёрный",
        BackgroundMode::Fullscreen => "во весь экран",
    }
}

fn is_still_image(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "tif" | "tiff"
    )
}

fn footer_bottom_y(banner_dimensions: Option<(usize, usize)>) -> f64 {
    let banner_height = banner_dimensions
        .map(|(width, height)| {
            let scale = (1080.0 / width as f64).min(1920.0 / height as f64).min(1.0);
            height as f64 * scale
        })
        .unwrap_or(0.0);
    (1920.0 - banner_height + 2.0).max(40.0)
}

fn zalipalka_preview_rect(screen: egui::Rect) -> egui::Rect {
    let size = screen.width() * ZALIPALKA_WIDTH_SHARE;
    egui::Rect::from_min_size(
        egui::pos2(
            screen.center().x - size * 0.5,
            screen.bottom() - size - screen.height() * ZALIPALKA_BOTTOM_MARGIN_SHARE,
        ),
        Vec2::splat(size),
    )
}

fn banner_preview_size(screen: egui::Rect, source_size: Vec2) -> Vec2 {
    let output_scale = (1080.0 / source_size.x)
        .min(1920.0 / source_size.y)
        .min(1.0);
    let preview_scale = (screen.width() / 1080.0).min(screen.height() / 1920.0);
    source_size * (output_scale * preview_scale)
}

fn fitted_banner_output_size(source: (usize, usize)) -> (u32, u32) {
    let (width, height) = source;
    let scale = (1080.0 / width as f64).min(1920.0 / height as f64).min(1.0);
    (
        (((width as f64 * scale).round() as u32).max(2)) / 2 * 2,
        (((height as f64 * scale).round() as u32).max(2)) / 2 * 2,
    )
}

fn fitted_banner_preview_rect(screen: egui::Rect, source_size: Vec2) -> egui::Rect {
    let banner_size = banner_preview_size(screen, source_size);
    egui::Rect::from_min_size(
        egui::pos2(
            screen.center().x - banner_size.x * 0.5,
            screen.bottom() - banner_size.y,
        ),
        banner_size,
    )
}

fn centered_banner_preview_rect(screen: egui::Rect, source_size: Vec2) -> egui::Rect {
    let banner_size = banner_preview_size(screen, source_size);
    egui::Rect::from_center_size(screen.center(), banner_size)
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

fn run_command_with_progress(
    command: &mut Command,
    label: &str,
    expected_duration: f64,
    on_progress: &mut dyn FnMut(f32),
) -> Result<(), String> {
    if expected_duration <= 0.0 {
        return run_command(command, label);
    }

    command
        .args(["-progress", "pipe:1", "-nostats"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| format!("{label}: не удалось запустить команду: {e}"))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("{label}: не удалось читать прогресс FFmpeg"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| format!("{label}: не удалось читать ошибки FFmpeg"))?;
    let stderr_thread = thread::spawn(move || {
        let mut buffer = String::new();
        let mut reader = BufReader::new(stderr);
        let _ = reader.read_to_string(&mut buffer);
        buffer
    });

    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        let Some(value) = line.strip_prefix("out_time_us=") else {
            continue;
        };
        let Ok(micros) = value.trim().parse::<i64>() else {
            continue;
        };
        let fraction = (micros as f64 / 1_000_000.0 / expected_duration) as f32;
        on_progress(fraction.clamp(0.0, 1.0));
    }

    let status = child
        .wait()
        .map_err(|e| format!("{label}: не удалось дождаться FFmpeg: {e}"))?;
    let stderr = stderr_thread.join().unwrap_or_default();
    if status.success() {
        Ok(())
    } else {
        Err(format!("{label}: {}", tail(&stderr, 1800)))
    }
}

/// Экранирует строку для JSON-задания публикатору.
fn json_string(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len() + 2);
    escaped.push('"');
    for character in value.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            character if character < ' ' => {
                escaped.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => escaped.push(character),
        }
    }
    escaped.push('"');
    escaped
}

/// Записывает сгенерированное описание в выбранную площадку.
fn apply_generated_description(
    publication: &mut PublicationSettings,
    platform: UploadPlatform,
    description: &str,
) {
    let limited: String = description
        .trim()
        .chars()
        .take(PUBLICATION_DESCRIPTION_LIMIT)
        .collect();
    match platform {
        UploadPlatform::TikTok => publication.tiktok.description = limited,
        UploadPlatform::YouTube => publication.youtube.description = limited,
    }
}

/// Записывает сгенерированный текст в поле «Текст для превью».
fn apply_generated_preview_text(publication: &mut PublicationSettings, text: &str) {
    publication.preview_text = limit_preview_text_words(text)
        .chars()
        .take(PUBLICATION_DESCRIPTION_LIMIT)
        .collect();
}

/// Раскладывает результат генерации Qwen по выбранному полю.
fn apply_generated_text(
    publication: &mut PublicationSettings,
    target: GeneratedTextTarget,
    text: &str,
) {
    match target {
        GeneratedTextTarget::Platform(platform) => {
            apply_generated_description(publication, platform, text);
        }
        GeneratedTextTarget::PreviewText => apply_generated_preview_text(publication, text),
    }
}

/// Записывает сгенерированный текст только в ту нарезку, для которой он был
/// запрошен: ищем ролик по `item_id`, а нарезку — по стабильному `slot`, а не
/// по позиции в списке (позиции меняются при удалении нарезок и роликов).
/// Если этот ролик сейчас открыт в интерфейсе, обновляем и видимую копию.
/// Возвращает `true`, если результат нашёл своего адресата.
fn store_generated_text(
    queue: &mut [QueueItem],
    selected_item_id: Option<u64>,
    selected_parts: &mut [PartSettings],
    item_id: u64,
    part_slot: usize,
    target: GeneratedTextTarget,
    text: &str,
) -> bool {
    let mut applied = false;
    if selected_item_id == Some(item_id) {
        if let Some(part) = selected_parts
            .iter_mut()
            .find(|part| part.slot == part_slot)
        {
            apply_generated_text(&mut part.publication, target, text);
            applied = true;
        }
    }
    if let Some(item) = queue.iter_mut().find(|item| item.id == item_id) {
        if let Some(part) = item
            .settings
            .part_settings
            .iter_mut()
            .find(|part| part.slot == part_slot)
        {
            apply_generated_text(&mut part.publication, target, text);
            applied = true;
        }
    }
    applied
}

/// Записывает путь сгенерированного превью только в ту нарезку, для которой
/// был запрос (ролик по `item_id`, нарезка по стабильному `slot`). Старое
/// сгенерированное приложение превью этой нарезки удаляется. Если ролик открыт,
/// обновляется и видимая копия. Возвращает `true`, если адресат найден.
fn store_generated_preview(
    queue: &mut [QueueItem],
    selected_item_id: Option<u64>,
    selected_parts: &mut [PartSettings],
    item_id: u64,
    part_slot: usize,
    preview_path: &str,
) -> bool {
    let mut applied = false;
    if selected_item_id == Some(item_id) {
        if let Some(part) = selected_parts
            .iter_mut()
            .find(|part| part.slot == part_slot)
        {
            remove_generated_preview(&part.publication.preview);
            part.publication.preview = preview_path.to_owned();
            applied = true;
        }
    }
    if let Some(item) = queue.iter_mut().find(|item| item.id == item_id) {
        if let Some(part) = item
            .settings
            .part_settings
            .iter_mut()
            .find(|part| part.slot == part_slot)
        {
            remove_generated_preview(&part.publication.preview);
            part.publication.preview = preview_path.to_owned();
            applied = true;
        }
    }
    applied
}

/// Скрипт Qwen для выбранного поля: описание площадки генерирует
/// `generate_description.py` (с хештегами), а текст для превью — отдельный
/// `generate_preview_text.py` (без хештегов).
fn generated_text_script(target: GeneratedTextTarget) -> &'static str {
    match target {
        GeneratedTextTarget::Platform(_) => "generate_description.py",
        GeneratedTextTarget::PreviewText => "generate_preview_text.py",
    }
}

/// Запускает для поля соответствующий скрипт Qwen.
fn run_qwen_generated_text(
    target: GeneratedTextTarget,
    subtitles: &str,
    keywords: &str,
) -> Result<String, String> {
    let script_name = generated_text_script(target);
    let kind = match target {
        GeneratedTextTarget::Platform(_) => "description",
        GeneratedTextTarget::PreviewText => "preview-text",
    };
    run_qwen_text_script(script_name, kind, subtitles, keywords)
}

/// Запускает локальную модель Qwen3.5-9B через Python-скрипт для генерации
/// описания с хештегами или текста для превью без хештегов по субтитрам и
/// ключевым словам.
fn run_qwen_text_script(
    script_name: &str,
    workspace_kind: &str,
    subtitles: &str,
    keywords: &str,
) -> Result<String, String> {
    let script = transcription_script_path(script_name)?;
    let models_dir = models_directory()?;
    let workspace = TempWorkspace::create(&format!("qwen-{workspace_kind}"))?;
    let subs_file = workspace.join("subtitles.txt");
    let out_file = workspace.join("result.txt");

    fs::write(&subs_file, subtitles)
        .map_err(|error| format!("Не удалось записать временный файл субтитров: {error}"))?;

    let mut command = hidden_command("python");
    command
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .arg(script)
        .arg("--subtitles-file")
        .arg(&subs_file)
        .arg("--keywords")
        .arg(keywords)
        .arg("--models-dir")
        .arg(&models_dir)
        .arg("--output")
        .arg(&out_file);

    let output = command
        .output()
        .map_err(|error| format!("Не удалось запустить Python для Qwen: {error}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let details = if !stderr.trim().is_empty() {
            tail(&stderr, 1500)
        } else {
            tail(&stdout, 1500)
        };
        return Err(details);
    }

    let generated = fs::read_to_string(&out_file)
        .map_err(|error| format!("Не удалось прочитать ответ Qwen: {error}"))?;
    let trimmed = generated.trim().to_owned();
    if trimmed.is_empty() {
        return Err("Модель Qwen вернула пустой текст.".to_owned());
    }
    Ok(trimmed)
}

/// Запускает локальную модель Qwen3.5-9B через Python-скрипт для поиска
/// заставок и рекламных вставок: кандидаты по субтитрам проверяются по кадрам,
/// а участки без текста длительнее 5 секунд проверяются покадрово отдельно.
/// Возвращает найденные интервалы в секундах (их может быть несколько);
/// пустой список — ничего не найдено.
fn run_qwen_intro_detection(
    cues: &[SubtitleCue],
    video: &Path,
    duration: f64,
) -> Result<(Vec<CutRange>, Vec<String>), String> {
    let script = transcription_script_path("detect_intro.py")?;
    let models_dir = models_directory()?;
    let workspace = TempWorkspace::create("qwen-intro")?;
    let frames_dir = workspace.join("frames");
    fs::create_dir_all(&frames_dir)
        .map_err(|error| format!("Не удалось создать временную папку кадров: {error}"))?;
    let cues_file = workspace.join("cues.txt");
    let out_file = workspace.join("intro.txt");

    let mut body = String::new();
    for (index, cue) in cues.iter().enumerate() {
        let text = cue.text.replace(['\t', '\r', '\n'], " ");
        body.push_str(&format!(
            "{}\t{:.3}\t{:.3}\t{}\n",
            index + 1,
            cue.start.max(0.0),
            cue.end.max(cue.start),
            text
        ));
    }
    fs::write(&cues_file, body)
        .map_err(|error| format!("Не удалось записать временный файл субтитров: {error}"))?;

    let mut command = hidden_command("python");
    command
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .arg(script)
        .arg("--subtitles-file")
        .arg(&cues_file)
        .arg("--video")
        .arg(video)
        .arg("--models-dir")
        .arg(&models_dir)
        .arg("--temp-dir")
        .arg(&frames_dir)
        .arg("--output")
        .arg(&out_file);
    if duration.is_finite() && duration > 0.0 {
        command.arg("--duration").arg(format!("{duration:.3}"));
    }

    let output = command
        .output()
        .map_err(|error| format!("Не удалось запустить Python для Qwen: {error}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let details = if !stderr.trim().is_empty() {
            tail(&stderr, 1500)
        } else {
            tail(&stdout, 1500)
        };
        return Err(details);
    }

    let answer = fs::read_to_string(&out_file)
        .map_err(|error| format!("Не удалось прочитать ответ Qwen: {error}"))?;
    let cuts = parse_qwen_intro_segments(&answer)?;
    Ok((cuts, parse_qwen_intro_warnings(&answer)))
}

/// Предупреждения `detect_intro.py`: строки ответа, начинающиеся с `#`
/// (сбой отдельного запроса, нехватка токенов контекста и т. п.).
fn parse_qwen_intro_warnings(answer: &str) -> Vec<String> {
    answer
        .lines()
        .filter_map(|line| line.trim().strip_prefix('#'))
        .map(|line| line.trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect()
}

/// Разбирает ответ `detect_intro.py`: по строке `начало конец` на каждый
/// найденный отрезок заставки или рекламы (в секундах), либо `none`.
fn parse_qwen_intro_segments(answer: &str) -> Result<Vec<CutRange>, String> {
    // Строки «# …» — предупреждения, они разбираются отдельно.
    let answer = answer
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let answer = answer.trim();
    if answer.is_empty() || answer.eq_ignore_ascii_case("none") {
        return Ok(Vec::new());
    }
    let mut segments: Vec<CutRange> = Vec::new();
    for line in answer.lines() {
        let numbers: Vec<f64> = line
            .split_whitespace()
            .filter_map(|part| part.replace(',', ".").parse::<f64>().ok())
            .collect();
        let (start, end) = match numbers.as_slice() {
            [start, end] => (*start, *end),
            _ => {
                return Err("Qwen вернул неожиданный ответ для заставки и рекламы.".to_owned());
            }
        };
        if let Some(range) = (CutRange { start, end }).normalized(end.max(0.0)) {
            if !segments
                .iter()
                .any(|existing| cut_ranges_equal(*existing, range))
            {
                segments.push(range);
            }
        }
    }
    segments.sort_by(|left, right| left.start.total_cmp(&right.start));
    Ok(segments)
}

/// Вертикальный кадр для показа в карточке: горизонтальная картинка по
/// центру, сверху и снизу — её же размытые отражения (как фон «Размытие»).
fn blurred_cover_image(source: &image::RgbaImage) -> egui::ColorImage {
    use image::imageops::{self, FilterType};
    let width = PREVIEW_FRAME_WIDTH as u32;
    let height = PREVIEW_FRAME_HEIGHT as u32;
    let small = if source.width() > width * 2 {
        let scale = (width * 2) as f64 / source.width() as f64;
        let target_height = ((source.height() as f64 * scale).round() as u32).max(1);
        imageops::resize(source, width * 2, target_height, FilterType::Triangle)
    } else {
        source.clone()
    };
    let main_height = ((width as f64 * small.height() as f64 / small.width() as f64).round()
        as u32)
        .clamp(1, height - 1);
    let main = imageops::resize(&small, width, main_height, FilterType::Triangle);
    let top_height = (height - main_height) / 2;
    let bottom_height = height - main_height - top_height;
    let band = |band_height: u32| {
        let scale =
            (width as f64 / small.width() as f64).max(band_height as f64 / small.height() as f64);
        let scaled_width = ((small.width() as f64 * scale).ceil() as u32).max(width);
        let scaled_height = ((small.height() as f64 * scale).ceil() as u32).max(band_height);
        let scaled = imageops::resize(&small, scaled_width, scaled_height, FilterType::Triangle);
        let x = (scaled_width - width) / 2;
        let y = (scaled_height - band_height) / 2;
        let cropped = imageops::crop_imm(&scaled, x, y, width, band_height).to_image();
        imageops::blur(&imageops::flip_vertical(&cropped), 6.0)
    };
    let mut canvas = image::RgbaImage::new(width, height);
    if top_height > 0 {
        imageops::overlay(&mut canvas, &band(top_height), 0, 0);
    }
    imageops::overlay(&mut canvas, &main, 0, top_height as i64);
    if bottom_height > 0 {
        imageops::overlay(
            &mut canvas,
            &band(bottom_height),
            0,
            (top_height + main_height) as i64,
        );
    }
    egui::ColorImage::from_rgba_unmultiplied(
        [PREVIEW_FRAME_WIDTH, PREVIEW_FRAME_HEIGHT],
        canvas.as_raw(),
    )
}

/// Временная вертикальная обложка, собранная из превью; удаляется сама.
struct TempCover {
    path: PathBuf,
}

impl TempCover {
    fn prepare(target: &PublishTarget, tx: &Sender<WorkerMessage>) -> Option<Self> {
        let source = target.preview.as_ref().filter(|path| path.is_file())?;
        let seq = PREVIEW_JOB_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = app_temp_root().join("covers");
        if let Err(error) = fs::create_dir_all(&root) {
            log(
                tx,
                format!("Превью: не удалось создать временную папку обложек ({error}), использую исходную картинку."),
            );
            return None;
        }
        let path = root.join(format!("cover-{}-{seq}.jpg", std::process::id()));
        match compose_cover(source, target.preview_background, &path) {
            Ok(()) => Some(Self { path }),
            Err(error) => {
                let _ = fs::remove_file(&path);
                log(
                    tx,
                    format!("Превью: не удалось собрать обложку ({error}), использую исходную картинку."),
                );
                None
            }
        }
    }
}

impl Drop for TempCover {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Собирает JSON-задание для встроенного публикатора.
fn uploader_payload(platform: UploadPlatform, video: &Path, target: &PublishTarget) -> String {
    let mut fields = vec![
        format!("\"video\": {}", json_string(&video.to_string_lossy())),
        format!("\"description\": {}", json_string(&target.description)),
        format!(
            "\"visibility\": {}",
            json_string(match target.visibility {
                PublishVisibility::Public => "public",
                PublishVisibility::Private => "private",
            })
        ),
    ];
    if let Some(cookies) = &target.cookies {
        fields.push(format!(
            "\"cookies_path\": {}",
            json_string(&cookies.to_string_lossy())
        ));
    }
    if let Some(data_dir) =
        account_data_directory(AccountPlatform::from_upload(platform), &target.account_id)
    {
        fields.push(format!(
            "\"data_dir\": {}",
            json_string(&data_dir.to_string_lossy())
        ));
    }
    if let Some(preview) = &target.preview {
        if preview.is_file() {
            fields.push(format!(
                "\"preview_image\": {}",
                json_string(&preview.to_string_lossy())
            ));
        }
    }
    if platform == UploadPlatform::TikTok {
        fields.push(format!("\"add_music\": {}", target.add_music));
    }
    if platform == UploadPlatform::YouTube {
        let title = video
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("video");
        fields.push(format!("\"title\": {}", json_string(title)));
    }
    format!("{{{}}}", fields.join(", "))
}

/// Собирает JSON-задание для встроенной отправки в Telegram.
fn telegram_payload(video: &Path, target: &TelegramTarget) -> String {
    let descriptions: Vec<String> = target
        .descriptions
        .iter()
        .map(|description| json_string(description))
        .collect();
    let mut fields = vec![
        format!("\"video\": {}", json_string(&video.to_string_lossy())),
        format!("\"chat_id\": {}", json_string(&target.chat_id)),
        format!("\"caption\": {}", json_string(target.caption)),
        format!("\"descriptions\": [{}]", descriptions.join(", ")),
    ];
    if let Some(preview) = &target.preview {
        if preview.is_file() {
            fields.push(format!(
                "\"preview_image\": {}",
                json_string(&preview.to_string_lossy())
            ));
        }
    }
    format!("{{{}}}", fields.join(", "))
}

/// Запускает встроенного Telegram-бота (aiogram) на одну отправку: видео с
/// жирной подписью, затем превью и описания. Процесс завершается сразу после
/// отправки, бот не следит за чатом и не отвечает на сообщения.
fn run_telegram_send(
    video: &Path,
    target: &TelegramTarget,
    tx: &Sender<WorkerMessage>,
) -> Result<(), String> {
    let script = uploaders::prepare("telegram")?;
    let python = uploaders::python("telegram");
    let payload = telegram_payload(video, target);
    let mut command = hidden_command(python.to_string_lossy().as_ref());
    command
        .env("VIDEO_STUDIO_INTERNAL", "1")
        .env("VIDEO_STUDIO_APP_DIR", project_root_directory())
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .arg("-u")
        .arg(&script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        format!(
            "Telegram: не удалось запустить Python ({}): {error}",
            python.display()
        )
    })?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Telegram: не удалось передать задание боту".to_owned())?;
    if let Err(error) = stdin.write_all(payload.as_bytes()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!(
            "Telegram: не удалось передать задание боту: {error}"
        ));
    }
    drop(stdin);
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Telegram: не удалось читать вывод бота".to_owned())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Telegram: не удалось читать ошибки бота".to_owned())?;
    let log_tx = tx.clone();
    let stdout_thread = thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let line = line.trim();
            if !line.is_empty() {
                log(&log_tx, line.to_owned());
            }
        }
    });
    let error_tx = tx.clone();
    let stderr_thread = thread::spawn(move || {
        let mut buffer = String::new();
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let line = line.trim();
            if !line.is_empty() {
                log(&error_tx, line.to_owned());
                buffer.push_str(line);
                buffer.push('\n');
            }
        }
        buffer
    });
    let status = child.wait().map_err(|error| format!("Telegram: {error}"))?;
    let _ = stdout_thread.join();
    let errors = stderr_thread.join().unwrap_or_default();
    if status.success() {
        Ok(())
    } else {
        Err(format!("Telegram: {}", tail(&errors, 1200)))
    }
}

/// Для какой нарезки идёт догенерация превью через Gemini и куда сохранить
/// итоговую картинку.
struct GeminiPreviewRequest {
    item_id: u64,
    part_slot: usize,
    output_image: PathBuf,
}

/// Уникальный путь для картинки Gemini в папке сгенерированных превью
/// (временная папка приложения), чтобы она удалялась вместе с остальными.
fn new_gemini_preview_path() -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    previews_directory().join(format!(
        "preview-gemini-{}-{}.png",
        std::process::id(),
        stamp
    ))
}

/// Строка вывода помощника Gemini, которой он сообщает путь к скачанной картинке.
const GEMINI_IMAGE_SAVED_MARKER: &str = "GEMINI_IMAGE_SAVED:";

/// Путь к картинке из строки-сигнала помощника Gemini.
fn parse_gemini_image_marker(line: &str) -> Option<PathBuf> {
    let path = line.trim().strip_prefix(GEMINI_IMAGE_SAVED_MARKER)?.trim();
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

/// Собирает JSON-задание для встроенного помощника Gemini.
fn gemini_preview_payload(
    account: &PublishAccount,
    preview: &Path,
    prompt: &str,
    output_image: &Path,
) -> String {
    let mut fields = vec![
        format!("\"cookies_path\": {}", json_string(&account.cookies)),
        format!(
            "\"preview_image\": {}",
            json_string(&preview.to_string_lossy())
        ),
        format!("\"prompt\": {}", json_string(prompt)),
        format!(
            "\"output_image\": {}",
            json_string(&output_image.to_string_lossy())
        ),
        format!(
            "\"logs_dir\": {}",
            json_string(&project_root_directory().join("logs").to_string_lossy())
        ),
    ];
    if let Some(data_dir) = account_data_directory(AccountPlatform::Gemini, &account.id) {
        fields.push(format!(
            "\"data_dir\": {}",
            json_string(&data_dir.to_string_lossy())
        ));
    }
    format!("{{{}}}", fields.join(", "))
}

/// Запускает встроенный помощник Gemini: он открывает сайт Gemini под
/// cookies выбранного аккаунта, прикрепляет превью и отправляет запрос.
fn run_gemini_preview_request(
    python: &Path,
    script: &Path,
    account: &PublishAccount,
    preview: &Path,
    prompt: &str,
    request: &GeminiPreviewRequest,
    tx: &Sender<WorkerMessage>,
) -> Result<(), String> {
    if let Some(parent) = request.output_image.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("не удалось создать папку превью: {error}"))?;
    }
    let payload = gemini_preview_payload(account, preview, prompt, &request.output_image);
    let mut command = hidden_command(python.to_string_lossy().as_ref());
    command
        .env("VIDEO_STUDIO_INTERNAL", "1")
        .env("VIDEO_STUDIO_APP_DIR", project_root_directory())
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .arg("-u")
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        format!(
            "не удалось запустить Python ({}): {error}",
            python.display()
        )
    })?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "не удалось передать задание Gemini".to_owned())?;
    if let Err(error) = stdin.write_all(payload.as_bytes()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("не удалось передать задание Gemini: {error}"));
    }
    drop(stdin);
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "не удалось читать вывод Gemini".to_owned())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "не удалось читать ошибки Gemini".to_owned())?;
    let log_tx = tx.clone();
    let item_id = request.item_id;
    let part_slot = request.part_slot;
    let stdout_thread = thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let line = line.trim();
            if let Some(path) = parse_gemini_image_marker(line) {
                if path.is_file() {
                    let _ = log_tx.send(WorkerMessage::GeminiPreviewReady {
                        item_id,
                        part_slot,
                        path,
                    });
                }
            } else if !line.is_empty() {
                log(&log_tx, line.to_owned());
            }
        }
    });
    let error_tx = tx.clone();
    let stderr_thread = thread::spawn(move || {
        let mut buffer = String::new();
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let line = line.trim();
            if !line.is_empty() {
                log(&error_tx, line.to_owned());
                buffer.push_str(line);
                buffer.push('\n');
            }
        }
        buffer
    });
    let status = child.wait();
    if status.is_ok() {
        // Сессия Gemini удаляется после генерации: профиль браузера нужен
        // только на время работы окна, cookies аккаунта остаются в json/accounts.
        if let Some(data_dir) = account_data_directory(AccountPlatform::Gemini, &account.id) {
            let _ = fs::remove_dir_all(data_dir);
        }
    }
    let status = status.map_err(|error| format!("ошибка ожидания Gemini: {error}"))?;
    let _ = stdout_thread.join();
    let errors = stderr_thread.join().unwrap_or_default();
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "не удалось отправить запрос: {}",
            tail(&errors, 1200)
        ))
    }
}

/// Запускает встроенный публикатор без окна консоли и транслирует его вывод
/// в журнал. Скрипт распаковывается из бинарника во внутреннюю папку, а
/// задание передаётся JSON-ом в stdin — снаружи скрипт ничего не сделает.
fn run_uploader(
    platform: UploadPlatform,
    video: &Path,
    target: &PublishTarget,
    tx: &Sender<WorkerMessage>,
) -> Result<(), String> {
    let script = uploaders::prepare(platform.key())?;
    let python = uploaders::python(platform.key());
    // Картинка превью превращается в вертикальную обложку с выбранным фоном.
    let cover = TempCover::prepare(target, tx);
    let prepared_target;
    let target = match &cover {
        Some(cover) => {
            prepared_target = PublishTarget {
                preview: Some(cover.path.clone()),
                ..target.clone()
            };
            &prepared_target
        }
        None => target,
    };
    let payload = uploader_payload(platform, video, target);
    let mut command = hidden_command(python.to_string_lossy().as_ref());
    command
        .env("VIDEO_STUDIO_INTERNAL", "1")
        .env("VIDEO_STUDIO_APP_DIR", project_root_directory())
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .arg("-u")
        .arg(&script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        format!(
            "{}: не удалось запустить Python ({}): {error}",
            platform.label(),
            python.display()
        )
    })?;
    let mut stdin = child.stdin.take().ok_or_else(|| {
        format!(
            "{}: не удалось передать задание публикатору",
            platform.label()
        )
    })?;
    if let Err(error) = stdin.write_all(payload.as_bytes()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!(
            "{}: не удалось передать задание публикатору: {error}",
            platform.label()
        ));
    }
    drop(stdin);
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("{}: не удалось читать вывод загрузчика", platform.label()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| format!("{}: не удалось читать ошибки загрузчика", platform.label()))?;
    let log_tx = tx.clone();
    let stdout_thread = thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let line = line.trim();
            if !line.is_empty() {
                log(&log_tx, line.to_owned());
            }
        }
    });
    let error_tx = tx.clone();
    let stderr_thread = thread::spawn(move || {
        let mut buffer = String::new();
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let line = line.trim();
            if !line.is_empty() {
                log(&error_tx, line.to_owned());
                buffer.push_str(line);
                buffer.push('\n');
            }
        }
        buffer
    });
    let status = child
        .wait()
        .map_err(|error| format!("{}: {error}", platform.label()))?;
    let _ = stdout_thread.join();
    let errors = stderr_thread.join().unwrap_or_default();
    if status.success() {
        Ok(())
    } else {
        Err(format!("{}: {}", platform.label(), tail(&errors, 1200)))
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
    use super::{
        centered_banner_preview_rect, clamp_timecode_input, clip_cues, color_to_ffmpeg,
        compact_log_message, cut_ranges_equal, effective_duration, effective_to_source_time,
        extracted_subtitle_path, fitted_banner_output_size, fitted_banner_preview_rect,
        footer_bottom_y, format_timecode, format_zoom, is_still_image, kept_ranges,
        lowercase_first_character, map_cues_through_cuts, merge_new_cut, new_part_settings,
        parse_ass_cues, parse_qwen_intro_segments, parse_qwen_intro_warnings, parse_srt_cues,
        parse_timecode, plan_zalipalka_runs, push_center_filters, queue_job, queue_progress,
        read_subtitle_file_state, remove_extracted_subtitles, remove_processed,
        retain_recent_log_lines, segment_range, subtitle_file_stamp, subtitle_line_baseline,
        timeline_duration, timeline_max_zoom, timeline_tick_step, timeline_time_to_x,
        timeline_x_to_time, timeline_zoom_scroll, timeline_zoom_step, wrap_preview_text,
        wrap_subtitle_text, zalipalka_preview_rect, BackgroundMode, CutRange, JobConfig,
        NewCutError, PartSettings, ProcessedRemoval, PublishVisibility, QueueItem, SubtitleCue,
        SubtitleRequest, SubtitleSourceMode, SubtitleSourceSettings, SubtitleState, UploadPlatform,
        VideoSettings, WorkerMessage, ZalipalkaRun, ZalipalkiSettings, MAX_PARTS, MAX_QUEUE_ITEMS,
        MAX_ZALIPALKA_RUNS, QUEUE_TAB_HEIGHT, QUEUE_TAB_WIDTH, RECOMMENDED_GIGAAM_MODEL,
        RECOMMENDED_WHISPER_MODEL, SUBTITLE_BASELINE_OFFSET, SUBTITLE_LINE_HEIGHT, SUBTITLE_TOP_Y,
        ZALIPALKA_BOTTOM_MARGIN_SHARE,
    };
    use eframe::egui::{pos2, Color32, Rect, Vec2};

    /// Уникальная временная папка теста внутри папки приложения (`temp/tests`).
    fn test_temp_dir(name: &str) -> std::path::PathBuf {
        let dir = super::app_temp_root().join("tests").join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn item_with_parts(slots: &[usize], total: usize) -> QueueItem {
        let mut item = QueueItem::default();
        item.path = "video.mp4".to_owned();
        item.settings.parts = slots.len();
        item.settings.segments_total = total;
        item.settings.part_settings = slots
            .iter()
            .map(|slot| PartSettings {
                slot: *slot,
                header: format!("часть {}", slot + 1),
                ..PartSettings::default()
            })
            .collect();
        item
    }

    #[test]
    fn new_parts_start_with_default_settings() {
        let mut used = PartSettings {
            header: "заголовок".to_owned(),
            banner_path: "banner.mp4".to_owned(),
            output_folder: "C:/export".to_owned(),
            speed: 3.0,
            use_subtitles: true,
            ..PartSettings::default()
        };
        used.publication.enabled = true;
        let fresh = new_part_settings(2);
        assert_eq!(fresh.slot, 2);
        assert!(fresh.header.is_empty());
        assert!(fresh.banner_path.is_empty());
        assert!(fresh.output_folder.is_empty());
        assert!(!fresh.use_subtitles);
        assert!(!fresh.publication.enabled);
        assert_eq!(fresh.speed, PartSettings::default().speed);
        let same_but_slot = PartSettings {
            slot: 2,
            ..PartSettings::default()
        };
        assert!(fresh.banner_mode == same_but_slot.banner_mode);
        assert!(used != fresh);
    }

    #[test]
    fn subtitle_source_is_shared_by_all_parts_of_a_video() {
        let mut item = item_with_parts(&[0, 1, 2], 3);
        item.settings.subtitle_source.mode = SubtitleSourceMode::GigaAm;
        item.settings.subtitle_source.gigaam_model = RECOMMENDED_GIGAAM_MODEL.to_owned();
        // Источник хранится в настройках ролика, а не нарезки, поэтому
        // убирание нарезки его не затрагивает.
        let id = item.id;
        let mut queue = vec![item];
        remove_processed(&mut queue, id, 0);
        assert_eq!(
            queue[0].settings.subtitle_source.mode,
            SubtitleSourceMode::GigaAm
        );
        assert_eq!(
            queue[0].settings.subtitle_source.gigaam_model,
            RECOMMENDED_GIGAAM_MODEL
        );
    }

    #[test]
    fn segment_ranges_stay_fixed_when_neighbours_are_removed() {
        assert_eq!(segment_range(90.0, 0, 3), (0.0, 30.0));
        assert_eq!(segment_range(90.0, 1, 3), (30.0, 30.0));
        assert_eq!(segment_range(90.0, 2, 3), (60.0, 30.0));
        // Без нарезки берётся всё видео, а последний отрезок забирает остаток.
        assert_eq!(segment_range(50.0, 0, 1), (0.0, 50.0));
        let (start, length) = segment_range(100.0, 2, 3);
        assert!((start - 200.0 / 3.0).abs() < 1e-9);
        assert!((start + length - 100.0).abs() < 1e-9);
    }

    #[test]
    fn job_keeps_the_original_segment_after_earlier_parts_were_processed() {
        // Из трёх нарезок первая обработана и убрана: оставшиеся — 2 и 3.
        let mut item = item_with_parts(&[1, 2], 3);
        item.settings.selected_part = 1;
        item.settings.part_settings[1].banner_path = "banner-three.mp4".to_owned();
        item.settings.part_settings[1].output_folder = "C:/three".to_owned();
        item.settings.part_settings[0].output_folder = "C:/two".to_owned();

        let job = queue_job(&item, &[]);
        assert_eq!(job.parts, 2);
        assert_eq!(job.segments_total, 3);
        assert_eq!(job.part_settings[job.selected_part].slot, 2);
        assert_eq!(job.output, std::path::PathBuf::from("C:/three"));
        assert_eq!(
            job.banner,
            Some(std::path::PathBuf::from("banner-three.mp4"))
        );

        item.settings.selected_part = 0;
        let job = queue_job(&item, &[]);
        assert_eq!(job.part_settings[job.selected_part].slot, 1);
        assert_eq!(job.output, std::path::PathBuf::from("C:/two"));
        assert!(job.banner.is_none());
    }

    #[test]
    fn removes_processed_part_and_selects_the_next_one() {
        let mut queue = vec![item_with_parts(&[0, 1, 2], 3)];
        let id = queue[0].id;
        queue[0].settings.part_settings[1].footer = "второй".to_owned();

        // Обработана первая нарезка: вперёд встаёт вторая, со своими настройками.
        let removal = remove_processed(&mut queue, id, 0);
        assert_eq!(
            removal,
            Some(ProcessedRemoval::Part {
                item_index: 0,
                remaining: 2
            })
        );
        let settings = &queue[0].settings;
        assert_eq!(settings.parts, 2);
        assert_eq!(settings.segments_total, 3);
        assert_eq!(settings.selected_part, 0);
        assert_eq!(settings.part_settings[0].slot, 1);
        assert_eq!(settings.part_settings[0].footer, "второй");

        // Обработана последняя из оставшихся в списке: выбирается предыдущая.
        remove_processed(&mut queue, id, 2);
        let settings = &queue[0].settings;
        assert_eq!(settings.parts, 1);
        assert_eq!(settings.selected_part, 0);
        assert_eq!(settings.part_settings[0].slot, 1);
    }

    #[test]
    fn removes_whole_video_when_it_has_no_more_parts() {
        let mut queue = vec![
            item_with_parts(&[0], 1),
            item_with_parts(&[0], 1),
            item_with_parts(&[0], 1),
        ];
        let ids: Vec<u64> = queue.iter().map(|item| item.id).collect();
        let removal = remove_processed(&mut queue, ids[1], 0);
        assert_eq!(
            removal,
            Some(ProcessedRemoval::Item {
                item_index: 1,
                removed_id: ids[1]
            })
        );
        // На месте убранного ролика теперь следующий.
        assert_eq!(
            queue.iter().map(|item| item.id).collect::<Vec<_>>(),
            [ids[0], ids[2]]
        );

        remove_processed(&mut queue, ids[0], 0);
        remove_processed(&mut queue, ids[2], 0);
        // Очередь не остаётся пустой: появляется чистый ролик.
        assert_eq!(queue.len(), 1);
        assert!(queue[0].path.is_empty());
        assert!(queue[0].settings == VideoSettings::default());
        assert_eq!(remove_processed(&mut queue, ids[0], 0), None);
    }

    #[test]
    fn centre_text_is_centred_on_both_axes() {
        let dir = test_temp_dir(&format!("video-studio-center-{}", std::process::id()));
        let mut filters = Vec::new();
        push_center_filters(
            &mut filters,
            "Привет",
            "font.ttf",
            "white",
            "black",
            "3",
            &dir,
        )
        .unwrap();
        assert_eq!(filters.len(), 1);
        assert!(filters[0].contains("x=(w-text_w)/2"));
        assert!(filters[0].contains("y=(h-text_h)/2+(0-0.0)*86.4"));

        let mut filters = Vec::new();
        push_center_filters(
            &mut filters,
            "первая строка вторая строка",
            "font.ttf",
            "white",
            "black",
            "3",
            &dir,
        )
        .unwrap();
        assert_eq!(filters.len(), 2);
        assert!(filters[0].contains("(0-0.5)*86.4"));
        assert!(filters[1].contains("(1-0.5)*86.4"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn limits_parts_and_queue_sizes_to_the_requested_values() {
        assert_eq!(MAX_PARTS, 10);
        assert_eq!(MAX_QUEUE_ITEMS, 100);
        assert_eq!(QUEUE_TAB_WIDTH, 36.0);
        assert_eq!(QUEUE_TAB_HEIGHT, 28.0);
    }

    #[test]
    fn normalizes_preview_height_difference_by_one_pixel() {
        let rgba = vec![255u8; 270 * 479 * 4];
        let normalized =
            super::normalize_preview_rgba(&rgba, 270, 480).expect("ожидалась нормализация");
        assert_eq!(normalized.len(), 270 * 480 * 4);
    }

    #[test]
    fn counts_queue_progress_by_all_queue_items() {
        let mut one = QueueItem::default();
        one.path = "one.mp4".to_owned();
        assert_eq!(queue_progress(&[one.clone()], 0), (1, 1));

        let mut two = QueueItem::default();
        two.path = "two.mp4".to_owned();
        let queue = vec![one, two];
        assert_eq!(queue_progress(&queue, 0), (1, 2));
        assert_eq!(queue_progress(&queue, 1), (2, 2));

        assert_eq!(queue_progress(&[], 0), (1, 1));
    }

    #[test]
    fn builds_individual_jobs_from_each_queue_item_settings() {
        let mut first = QueueItem::default();
        first.path = "first.mp4".to_owned();
        first.settings.parts = 2;
        first.settings.segments_total = 2;
        first.settings.part_settings = vec![
            PartSettings {
                header: "  Заголовок  ".to_owned(),
                output_folder: "C:/export-one".to_owned(),
                ..PartSettings::default()
            },
            PartSettings {
                slot: 1,
                ..PartSettings::default()
            },
        ];
        let mut second = QueueItem::default();
        second.path = "second.mp4".to_owned();
        second.settings.part_settings = vec![PartSettings {
            banner_path: "banner.mp4".to_owned(),
            output_folder: "C:/export-two".to_owned(),
            ..PartSettings::default()
        }];

        let cues = vec![SubtitleCue {
            start: 0.1,
            end: 0.4,
            text: "привет".to_owned(),
        }];
        let first_job = queue_job(&first, &cues);
        let second_job = queue_job(&second, &[]);

        assert_eq!(first_job.input, std::path::PathBuf::from("first.mp4"));
        assert_eq!(first_job.output, std::path::PathBuf::from("C:/export-one"));
        assert_eq!(first_job.parts, 2);
        assert_eq!(first_job.part_settings.len(), 2);
        assert_eq!(first_job.part_settings[0].header, "Заголовок");
        assert_eq!(first_job.subtitle_cues, cues);
        assert!(second_job.subtitle_cues.is_empty());
        assert!(first_job.banner.is_none());

        assert_eq!(second_job.parts, 1);
        assert_eq!(second_job.output, std::path::PathBuf::from("C:/export-two"));
        assert_eq!(
            second_job.banner,
            Some(std::path::PathBuf::from("banner.mp4"))
        );
    }

    #[test]
    fn subtitle_source_is_ready_only_with_a_selected_model_or_existing_file() {
        let dir = test_temp_dir(&format!("vs-subtitle-source-{}", std::process::id()));
        let video = dir.join("video.mp4");
        std::fs::write(&video, b"").unwrap();
        let video_text = video.to_string_lossy().into_owned();

        let mut source = SubtitleSourceSettings::default();
        assert_eq!(source.mode, SubtitleSourceMode::Whisper);
        assert!(source.gigaam_model.is_empty());
        assert!(source.request(&video_text).is_none());

        source.model = "unknown-model".to_owned();
        assert!(source.request(&video_text).is_none());

        source.model = RECOMMENDED_WHISPER_MODEL.to_owned();
        assert_eq!(
            source.request(&video_text),
            Some(SubtitleRequest::Whisper {
                input: video.clone(),
                model: RECOMMENDED_WHISPER_MODEL.to_owned(),
            })
        );
        assert!(source.request("").is_none());

        source.mode = SubtitleSourceMode::GigaAm;
        assert!(source.request(&video_text).is_none());
        source.gigaam_model = RECOMMENDED_GIGAAM_MODEL.to_owned();
        let gigaam_request = SubtitleRequest::GigaAm {
            input: video.clone(),
            model: RECOMMENDED_GIGAAM_MODEL.to_owned(),
        };
        assert_eq!(source.request(&video_text), Some(gigaam_request.clone()));
        assert_eq!(
            gigaam_request.output_path(),
            extracted_subtitle_path(&video, &format!("gigaam-{RECOMMENDED_GIGAAM_MODEL}"))
        );
        source.gigaam_model = super::FAST_GIGAAM_MODEL.to_owned();
        assert_eq!(
            source.request(&video_text),
            Some(SubtitleRequest::GigaAm {
                input: video.clone(),
                model: super::FAST_GIGAAM_MODEL.to_owned(),
            })
        );
        source.gigaam_model.clear();
        assert!(source.request(&video_text).is_none());
        source.gigaam_model = "unknown-model".to_owned();
        assert!(source.request(&video_text).is_none());
        source.gigaam_model = RECOMMENDED_GIGAAM_MODEL.to_owned();
        assert!(source.request("").is_none());

        let subtitles = dir.join("file.srt");
        source.mode = SubtitleSourceMode::File;
        source.file = subtitles.to_string_lossy().into_owned();
        assert!(source.request(&video_text).is_none());

        std::fs::write(&subtitles, "1\n00:00:00,000 --> 00:00:01,000\nпривет\n").unwrap();
        assert_eq!(
            source.request(&video_text),
            Some(SubtitleRequest::File {
                input: video.clone(),
                file: subtitles.clone(),
            })
        );
        assert!(source.request("").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stores_extracted_subtitles_next_to_video_and_rereads_edited_file() {
        let dir = test_temp_dir(&format!("vs-extracted-subtitles-{}", std::process::id()));
        let video = dir.join("vs-extracted-subtitles.mp4");
        let output = extracted_subtitle_path(&video, RECOMMENDED_WHISPER_MODEL);
        assert_eq!(
            output,
            video.with_file_name(format!(
                "vs-extracted-subtitles.{}.srt",
                RECOMMENDED_WHISPER_MODEL
            ))
        );
        std::fs::write(&output, "1\n00:00:00,000 --> 00:00:01,000\nпривет\n").unwrap();
        let stamp = subtitle_file_stamp(&output);
        assert!(stamp.is_some());
        assert!(matches!(
            read_subtitle_file_state(&output, stamp),
            SubtitleState::Ready { ref cues, .. } if cues.len() == 1
        ));

        std::fs::write(&output, "").unwrap();
        assert!(matches!(
            read_subtitle_file_state(&output, subtitle_file_stamp(&output)),
            SubtitleState::Failed { .. }
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removes_extracted_subtitles_but_keeps_user_subtitle_file() {
        use std::collections::HashMap;

        let dir = test_temp_dir(&format!(
            "vs-remove-extracted-subtitles-{}",
            std::process::id()
        ));
        let video = dir.join("video.mp4");
        std::fs::write(&video, b"").unwrap();
        let whisper_file = extracted_subtitle_path(&video, RECOMMENDED_WHISPER_MODEL);
        let gigaam_file = extracted_subtitle_path(&video, "gigaam-v2_rnnt");
        let user_file = dir.join("my-subtitles.srt");
        for path in [&whisper_file, &gigaam_file, &user_file] {
            std::fs::write(path, "1\n00:00:00,000 --> 00:00:01,000\nпривет\n").unwrap();
        }

        let mut states = HashMap::new();
        states.insert(
            1,
            HashMap::from([
                (
                    SubtitleRequest::Whisper {
                        input: video.clone(),
                        model: RECOMMENDED_WHISPER_MODEL.to_owned(),
                    },
                    SubtitleState::Ready {
                        cues: Vec::new(),
                        file_stamp: None,
                    },
                ),
                (
                    SubtitleRequest::GigaAm {
                        input: video.clone(),
                        model: RECOMMENDED_GIGAAM_MODEL.to_owned(),
                    },
                    SubtitleState::Failed {
                        error: "тест".to_owned(),
                        file_stamp: None,
                    },
                ),
                (
                    SubtitleRequest::File {
                        input: video.clone(),
                        file: user_file.clone(),
                    },
                    SubtitleState::Ready {
                        cues: Vec::new(),
                        file_stamp: None,
                    },
                ),
            ]),
        );

        remove_extracted_subtitles(&mut states);

        assert!(states.is_empty());
        assert!(!whisper_file.exists());
        assert!(!gigaam_file.exists());
        assert!(user_file.is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn publication_defaults_to_public_visibility_for_both_platforms() {
        let defaults = PartSettings::default().publication;
        assert!(!defaults.enabled);
        assert!(!defaults.tiktok.enabled);
        assert!(defaults.tiktok.keywords.is_empty());
        assert!(!defaults.tiktok.add_music);
        assert!(!defaults.youtube.enabled);
        assert!(defaults.youtube.keywords.is_empty());
        assert!(!defaults.youtube.add_music);
        assert_eq!(defaults.tiktok.visibility, PublishVisibility::Public);
        assert_eq!(defaults.youtube.visibility, PublishVisibility::Public);
    }

    #[test]
    fn publication_defaults_to_parser_mode() {
        let defaults = PartSettings::default().publication;
        assert_eq!(defaults.mode, super::PublishMode::Parser);
        assert_eq!(super::PublishMode::Telegram.label(), "Прислать в телеграм");
        assert_eq!(super::PublishMode::Parser.label(), "Парсер");
        assert_eq!(super::PublishMode::Emulator.label(), "Эмулятор");
    }

    #[test]
    fn telegram_mode_validates_recipient_and_uses_it_for_temporary_output() {
        let mut settings = VideoSettings::default();
        {
            let publication = &mut settings.part_settings[0].publication;
            publication.enabled = true;
            publication.mode = super::PublishMode::Telegram;
            publication.tiktok.enabled = true;
        }
        assert_eq!(
            super::video_publication_error(&settings),
            Some("Публикация включена, но не указан аккаунт Telegram для TikTok")
        );
        assert!(!super::video_publishes(&settings));

        settings.part_settings[0].publication.tiktok.telegram = "плохой аккаунт".to_owned();
        assert_eq!(
            super::video_publication_error(&settings),
            Some("Аккаунт Telegram для TikTok указан неверно: введите @username или числовой ID")
        );
        assert!(!super::video_publishes(&settings));

        // В режиме Telegram браузерные аккаунты TikTok не нужны.
        settings.part_settings[0].publication.tiktok.telegram = "  @tiktok_rec  ".to_owned();
        assert!(super::video_publication_error(&settings).is_none());
        assert!(super::video_publishes(&settings));
        assert!(settings.part_settings[0].publication.targets().is_empty());

        settings.part_settings[0].publication.youtube.enabled = true;
        assert_eq!(
            super::video_publication_error(&settings),
            Some("Публикация включена, но не указан аккаунт Telegram для YouTube Shorts")
        );
        settings.part_settings[0].publication.youtube.telegram = "-1001234567890".to_owned();
        assert!(super::video_publication_error(&settings).is_none());
        assert!(super::video_publishes(&settings));

        // В режиме парсера аккаунт Telegram не заменяет выбранные аккаунты.
        settings.part_settings[0].publication.mode = super::PublishMode::Emulator;
        assert_eq!(
            super::video_publication_error(&settings),
            Some("Публикация включена, но не выбран ни один аккаунт TikTok")
        );
        assert!(!super::video_publishes(&settings));
    }

    #[test]
    fn telegram_targets_send_tiktok_then_youtube_packages_with_their_own_content() {
        let dir = test_temp_dir(&format!("vs-telegram-plan-{}", std::process::id()));
        let preview = dir.join("preview.jpg");
        std::fs::write(&preview, b"preview").unwrap();

        let mut publication = super::PublicationSettings::default();
        publication.enabled = true;
        publication.mode = super::PublishMode::Telegram;
        publication.preview = preview.to_string_lossy().into_owned();
        publication.tiktok.enabled = true;
        publication.tiktok.telegram = "@same_user".to_owned();
        publication.tiktok.description = "  Описание TikTok  ".to_owned();
        publication.youtube.enabled = true;
        publication.youtube.telegram = "SAME_USER".to_owned();
        publication.youtube.description = "Описание YouTube".to_owned();

        // Один и тот же получатель получает сначала пакет TikTok, затем YouTube.
        let targets = publication.telegram_targets();
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].chat_id, "@same_user");
        assert_eq!(targets[0].caption, "Видео для TikTok");
        assert_eq!(targets[0].descriptions, vec!["Описание TikTok".to_owned()]);
        assert_eq!(targets[0].preview.as_deref(), Some(preview.as_path()));
        assert_eq!(targets[1].chat_id, "@SAME_USER");
        assert_eq!(targets[1].caption, "Видео для YouTube Shorts");
        assert_eq!(targets[1].descriptions, vec!["Описание YouTube".to_owned()]);
        assert_eq!(targets[1].preview.as_deref(), Some(preview.as_path()));

        // Разные получатели: каждому уходит только пакет его площадки.
        publication.tiktok.telegram = "tiktok_rec".to_owned();
        publication.youtube.telegram = "@youtube_rec".to_owned();
        let targets = publication.telegram_targets();
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].chat_id, "@tiktok_rec");
        assert_eq!(targets[0].caption, "Видео для TikTok");
        assert_eq!(targets[0].descriptions, vec!["Описание TikTok".to_owned()]);
        assert_eq!(targets[1].chat_id, "@youtube_rec");
        assert_eq!(targets[1].caption, "Видео для YouTube Shorts");
        assert_eq!(targets[1].descriptions, vec!["Описание YouTube".to_owned()]);

        // Пустое описание площадки не отправляется, но подпись и видео остаются.
        publication.youtube.description = "   ".to_owned();
        let targets = publication.telegram_targets();
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[1].caption, "Видео для YouTube Shorts");
        assert!(targets[1].descriptions.is_empty());

        publication.youtube.enabled = false;
        let targets = publication.telegram_targets();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].caption, "Видео для TikTok");
        assert_eq!(targets[0].descriptions, vec!["Описание TikTok".to_owned()]);

        publication.tiktok.enabled = false;
        publication.youtube.enabled = true;
        publication.youtube.description = "Описание YouTube".to_owned();
        let targets = publication.telegram_targets();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].caption, "Видео для YouTube Shorts");
        assert_eq!(targets[0].descriptions, vec!["Описание YouTube".to_owned()]);

        // Несуществующее превью не попадает в задание.
        std::fs::remove_file(&preview).unwrap();
        assert!(publication.telegram_targets()[0].preview.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn telegram_queue_job_plans_recipients_without_browser_uploaders() {
        let mut item = QueueItem::default();
        item.path = "video.mp4".to_owned();
        let publication = &mut item.settings.part_settings[0].publication;
        publication.enabled = true;
        publication.mode = super::PublishMode::Telegram;
        publication.tiktok.enabled = true;
        publication.tiktok.telegram = "123456".to_owned();
        publication.youtube.enabled = true;
        publication.youtube.telegram = "@channel".to_owned();

        let job = queue_job(&item, &[]);
        assert!(job.temp_output);
        assert!(job.publish[0].targets.is_empty());
        assert_eq!(job.publish[0].telegram.len(), 2);
        assert_eq!(job.publish[0].telegram[0].chat_id, "123456");
        assert_eq!(job.publish[0].telegram[0].caption, "Видео для TikTok");
        assert_eq!(job.publish[0].telegram[1].chat_id, "@channel");
        assert_eq!(
            job.publish[0].telegram[1].caption,
            "Видео для YouTube Shorts"
        );
    }

    #[test]
    fn telegram_payload_includes_only_existing_preview_and_plain_descriptions() {
        let dir = test_temp_dir(&format!("vs-telegram-payload-{}", std::process::id()));
        let preview = dir.join("preview.jpg");
        let missing = dir.join("missing.jpg");
        std::fs::write(&preview, b"preview").unwrap();

        let video = std::path::Path::new("clip_edited.mp4");
        let mut target = super::TelegramTarget {
            chat_id: "@recipient".to_owned(),
            caption: "Видео для TikTok",
            descriptions: vec!["Описание TikTok".to_owned()],
            preview: Some(preview.clone()),
        };
        let json = super::telegram_payload(video, &target);
        assert!(json.contains(&format!(
            "\"video\": {}",
            super::json_string(&video.to_string_lossy())
        )));
        assert!(json.contains("\"chat_id\": \"@recipient\""));
        assert!(json.contains("\"caption\": \"Видео для TikTok\""));
        assert!(json.contains("\"descriptions\": [\"Описание TikTok\"]"));
        assert!(json.contains(&format!(
            "\"preview_image\": {}",
            super::json_string(&preview.to_string_lossy())
        )));
        // Описание передаётся отдельным полем без разметки и подписи.
        assert!(!json.contains("<b>"));
        assert!(!json.contains("parse_mode"));

        target.preview = Some(missing);
        let json = super::telegram_payload(video, &target);
        assert!(!json.contains("preview_image"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn test_account(platform: UploadPlatform, number: usize) -> super::PublishAccount {
        super::PublishAccount {
            id: format!("{}-{number}", platform.key()),
            name: format!("Аккаунт {number}"),
            cookies: format!("{}-{number}.txt", platform.key()),
        }
    }

    #[test]
    fn tiktok_add_music_is_included_only_in_tiktok_payload() {
        let mut pub_settings = super::PublicationSettings::default();
        pub_settings.enabled = true;
        pub_settings.tiktok.enabled = true;
        pub_settings.tiktok.add_music = true;
        pub_settings.tiktok.accounts = vec![test_account(UploadPlatform::TikTok, 1)];
        pub_settings.youtube.enabled = true;
        pub_settings.youtube.add_music = true;
        pub_settings.youtube.accounts = vec![test_account(UploadPlatform::YouTube, 1)];

        let targets = pub_settings.targets();
        assert_eq!(targets.len(), 2);
        assert!(targets[0].add_music);
        assert!(!targets[1].add_music);

        let video = std::path::Path::new("clip.mp4");
        let tiktok_json = super::uploader_payload(UploadPlatform::TikTok, video, &targets[0]);
        let youtube_json = super::uploader_payload(UploadPlatform::YouTube, video, &targets[1]);
        assert!(tiktok_json.contains("\"add_music\": true"));
        assert!(!youtube_json.contains("\"add_music\""));
    }

    #[test]
    fn blurred_cover_is_vertical_with_the_picture_in_the_middle() {
        let source = image::RgbaImage::from_pixel(320, 180, image::Rgba([200, 30, 30, 255]));
        let cover = super::blurred_cover_image(&source);
        assert_eq!(
            cover.size,
            [super::PREVIEW_FRAME_WIDTH, super::PREVIEW_FRAME_HEIGHT]
        );
        let middle = cover.pixels[(super::PREVIEW_FRAME_HEIGHT / 2) * super::PREVIEW_FRAME_WIDTH
            + super::PREVIEW_FRAME_WIDTH / 2];
        assert_eq!(middle.to_array(), [200, 30, 30, 255]);
        // Сверху и снизу — размытое продолжение той же картинки, не пустота.
        let top = cover.pixels[super::PREVIEW_FRAME_WIDTH * 5 + 100];
        assert!(top.a() == 255 && top.r() > 100);
    }

    #[test]
    #[ignore = "требует установленный FFmpeg"]
    fn composes_vertical_cover_for_every_background() {
        let dir = test_temp_dir(&format!("vs-cover-{}", std::process::id()));
        let source = dir.join("wide.jpg");
        let status = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg("testsrc2=size=640x360:rate=1:duration=1")
            .args(["-frames:v", "1"])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success());
        for mode in [
            BackgroundMode::Blur,
            BackgroundMode::Black,
            BackgroundMode::Fullscreen,
        ] {
            let output = dir.join(format!("{}.jpg", super::background_label(mode)));
            super::compose_cover(&source, mode, &output).unwrap();
            assert_eq!(
                super::probe_video_dimensions(&output).unwrap(),
                (1080, 1920)
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn selects_the_shared_preview_only_when_the_file_exists() {
        let dir = test_temp_dir(&format!("vs-preview-selection-{}", std::process::id()));
        let file = dir.join("preview.jpg");
        let missing = dir.join("missing-preview.jpg");
        std::fs::write(&file, b"preview").unwrap();

        let mut settings = super::PublicationSettings::default();
        assert_eq!(super::selected_preview_path(&settings), None);
        settings.preview = file.to_string_lossy().into_owned();
        assert_eq!(super::selected_preview_path(&settings), Some(file.clone()));
        settings.preview = missing.to_string_lossy().into_owned();
        assert_eq!(super::selected_preview_path(&settings), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn publication_targets_share_the_part_preview() {
        let mut settings = super::PublicationSettings::default();
        settings.enabled = true;
        settings.preview = "C:/previews/shared.jpg".to_owned();
        settings.tiktok.enabled = true;
        settings.tiktok.accounts = vec![test_account(UploadPlatform::TikTok, 1)];
        settings.youtube.enabled = true;
        settings.youtube.accounts = vec![test_account(UploadPlatform::YouTube, 1)];

        let targets = settings.targets();
        assert_eq!(targets.len(), 2);
        for target in &targets {
            assert_eq!(
                target.preview,
                Some(std::path::PathBuf::from("C:/previews/shared.jpg"))
            );
        }
    }

    #[test]
    fn uploader_payload_includes_preview_image_only_when_file_exists() {
        let dir = test_temp_dir(&format!("vs-preview-payload-{}", std::process::id()));
        let preview = dir.join("preview.jpg");
        let missing = dir.join("missing.jpg");
        std::fs::write(&preview, b"preview").unwrap();

        let video = std::path::Path::new("clip.mp4");
        let mut target = super::PublishTarget {
            platform: UploadPlatform::TikTok,
            visibility: PublishVisibility::Public,
            description: "Описание".to_owned(),
            cookies: None,
            account_id: String::new(),
            account_name: String::new(),
            add_music: false,
            preview: Some(preview.clone()),
            preview_background: BackgroundMode::Blur,
        };
        let json = super::uploader_payload(UploadPlatform::TikTok, video, &target);
        let expected = format!(
            "\"preview_image\": {}",
            super::json_string(&preview.to_string_lossy())
        );
        assert!(json.contains(&expected));

        target.preview = Some(missing);
        let json = super::uploader_payload(UploadPlatform::TikTok, video, &target);
        assert!(!json.contains("preview_image"));

        target.preview = None;
        let json = super::uploader_payload(UploadPlatform::YouTube, video, &target);
        assert!(!json.contains("preview_image"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn applies_generated_description_only_to_target_platform() {
        let mut pub_settings = super::PublicationSettings::default();
        super::apply_generated_description(
            &mut pub_settings,
            UploadPlatform::TikTok,
            "Описание TikTok\n#тег1 #тег2",
        );
        assert_eq!(
            pub_settings.tiktok.description,
            "Описание TikTok\n#тег1 #тег2"
        );
        assert!(pub_settings.youtube.description.is_empty());

        super::apply_generated_description(
            &mut pub_settings,
            UploadPlatform::YouTube,
            "Описание YouTube\n#yt",
        );
        assert_eq!(
            pub_settings.tiktok.description,
            "Описание TikTok\n#тег1 #тег2"
        );
        assert_eq!(pub_settings.youtube.description, "Описание YouTube\n#yt");
    }

    #[test]
    fn publication_requires_temp_output_only_without_export_folder() {
        let mut item = QueueItem::default();
        item.path = "video.mp4".to_owned();
        {
            let publication = &mut item.settings.part_settings[0].publication;
            publication.enabled = true;
            publication.tiktok.enabled = true;
            publication.tiktok.accounts = vec![super::PublishAccount {
                id: "tiktok-1".to_owned(),
                name: "Первый TikTok".to_owned(),
                cookies: "tiktok-1.txt".to_owned(),
            }];
            publication.tiktok.description = "  Описание TikTok  ".to_owned();
            publication.tiktok.visibility = PublishVisibility::Private;
            publication.youtube.enabled = true;
            publication.youtube.accounts = vec![super::PublishAccount {
                id: "youtube-1".to_owned(),
                name: "Первый YouTube".to_owned(),
                cookies: "youtube-1.txt".to_owned(),
            }];
            publication.youtube.description = "  Описание YouTube  ".to_owned();
        }

        let temp_job = queue_job(&item, &[]);
        assert!(temp_job.temp_output);
        assert!(temp_job.output.starts_with(super::publish_temp_root()));
        assert_eq!(temp_job.publish.len(), 1);
        let targets = &temp_job.publish[0].targets;
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].platform, UploadPlatform::TikTok);
        assert_eq!(targets[0].description, "Описание TikTok");
        assert_eq!(targets[0].visibility, PublishVisibility::Private);
        assert_eq!(targets[1].platform, UploadPlatform::YouTube);
        assert_eq!(targets[1].description, "Описание YouTube");
        assert_eq!(targets[1].visibility, PublishVisibility::Public);

        item.settings.part_settings[0].output_folder = "C:/export".to_owned();
        let saved_job = queue_job(&item, &[]);
        assert!(!saved_job.temp_output);
        assert_eq!(saved_job.output, std::path::PathBuf::from("C:/export"));

        item.settings.part_settings[0].output_folder.clear();
        item.settings.part_settings[0].publication.enabled = false;
        let idle_job = queue_job(&item, &[]);
        assert!(!idle_job.temp_output);
        assert!(idle_job.publish[0].targets.is_empty());
    }

    #[test]
    fn builds_publication_plans_separately_for_each_part() {
        let mut item = QueueItem::default();
        item.path = "video.mp4".to_owned();
        item.settings.parts = 2;
        let mut second = PartSettings::default();
        second.publication.enabled = true;
        second.publication.youtube.enabled = true;
        second.publication.youtube.accounts = vec![super::PublishAccount {
            id: "youtube-1".to_owned(),
            name: "YouTube".to_owned(),
            cookies: String::new(),
        }];
        second.publication.youtube.description = "Вторая часть".to_owned();
        let mut first = PartSettings::default();
        first.publication.enabled = true;
        first.publication.tiktok.enabled = true;
        first.publication.tiktok.description = "Первая часть".to_owned();
        first.publication.tiktok.accounts = vec![super::PublishAccount {
            id: "tiktok-1".to_owned(),
            name: "TikTok".to_owned(),
            cookies: "tiktok-cookies.txt".to_owned(),
        }];
        item.settings.part_settings = vec![first, second];

        let job = queue_job(&item, &[]);
        assert_eq!(job.publish.len(), 2);
        assert_eq!(job.publish[0].targets.len(), 1);
        assert_eq!(job.publish[0].targets[0].platform, UploadPlatform::TikTok);
        assert_eq!(job.publish[0].targets[0].description, "Первая часть");
        assert_eq!(
            job.publish[0].targets[0].cookies,
            Some(std::path::PathBuf::from("tiktok-cookies.txt"))
        );
        assert_eq!(job.publish[1].targets.len(), 1);
        assert_eq!(job.publish[1].targets[0].platform, UploadPlatform::YouTube);
        assert_eq!(job.publish[1].targets[0].description, "Вторая часть");
        assert!(job.publish[1].targets[0].cookies.is_none());
        assert!(job.temp_output);
    }

    #[test]
    fn selects_only_current_part_for_run_and_publication() {
        let mut item = QueueItem::default();
        item.path = "video.mp4".to_owned();
        item.settings.parts = 2;
        item.settings.selected_part = 1;
        item.settings.part_settings = vec![PartSettings::default(), PartSettings::default()];
        item.settings.part_settings[0].publication.enabled = true;
        item.settings.part_settings[0].publication.tiktok.enabled = true;
        item.settings.part_settings[0].publication.tiktok.accounts =
            vec![test_account(UploadPlatform::TikTok, 1)];

        let job = queue_job(&item, &[]);
        assert_eq!(job.selected_part, 1);
        assert_eq!(job.parts, 2);
        // Первая нарезка публикуется, но выбрана вторая — временная папка
        // для неё не нужна.
        assert!(!job.temp_output);
        assert!(!job.publish[0].targets.is_empty());
        assert!(job.publish[1].targets.is_empty());

        item.settings.part_settings[1].publication.enabled = true;
        item.settings.part_settings[1].publication.youtube.enabled = true;
        item.settings.part_settings[1].publication.youtube.accounts =
            vec![test_account(UploadPlatform::YouTube, 1)];
        let job = queue_job(&item, &[]);
        assert!(job.temp_output);
        assert_eq!(job.publish[1].targets.len(), 1);
        assert_eq!(job.publish[1].targets[0].platform, UploadPlatform::YouTube);
    }

    #[test]
    fn validates_publication_platforms_for_selected_part() {
        let mut settings = VideoSettings::default();
        assert!(super::video_publication_error(&settings).is_none());
        assert!(!super::video_publishes(&settings));

        settings.parts = 2;
        settings.selected_part = 1;
        settings.part_settings = vec![PartSettings::default(), PartSettings::default()];
        // Публикация первой нарезки не влияет на запуск второй.
        settings.part_settings[0].publication.enabled = true;
        assert!(super::video_publication_error(&settings).is_none());
        assert!(!super::video_publishes(&settings));

        settings.part_settings[1].publication.enabled = true;
        assert_eq!(
            super::video_publication_error(&settings),
            Some("Публикация включена, но не выбрана ни одна платформа")
        );
        assert!(!super::video_publishes(&settings));

        settings.part_settings[1].publication.youtube.enabled = true;
        assert_eq!(
            super::video_publication_error(&settings),
            Some("Публикация включена, но не выбран ни один аккаунт YouTube")
        );
        assert!(!super::video_publishes(&settings));

        settings.part_settings[1].publication.youtube.accounts =
            vec![test_account(UploadPlatform::YouTube, 1)];
        assert!(super::video_publication_error(&settings).is_none());
        assert!(super::video_publishes(&settings));

        settings.part_settings[1].publication.tiktok.enabled = true;
        assert_eq!(
            super::video_publication_error(&settings),
            Some("Публикация включена, но не выбран ни один аккаунт TikTok")
        );
        settings.part_settings[1].publication.tiktok.accounts =
            vec![test_account(UploadPlatform::TikTok, 1)];
        assert!(super::video_publication_error(&settings).is_none());
    }

    #[test]
    fn detects_cookies_platform_by_domains() {
        assert_eq!(
            super::detect_cookies_platform(".tiktok.com\tTRUE\t/\tTRUE\t0\tsessionid\tabc\n", None),
            Some(super::AccountPlatform::TikTok)
        );
        assert_eq!(
            super::detect_cookies_platform(
                ".youtube.com\tTRUE\t/\tTRUE\t0\tSID\tabc\n.google.com\tTRUE\t/\tTRUE\t0\tSAPISID\tabc\n",
                None
            ),
            Some(super::AccountPlatform::YouTube)
        );
        assert_eq!(
            super::detect_cookies_platform(
                ".google.com\tTRUE\t/\tTRUE\t0\tSID\tabc\n",
                Some(std::path::Path::new("gemini.google.com_cookies.txt"))
            ),
            Some(super::AccountPlatform::Gemini)
        );
        assert_eq!(
            super::detect_cookies_platform("gemini.google.com\tTRUE\t/\tTRUE\t0\tSID\tabc\n", None),
            Some(super::AccountPlatform::Gemini)
        );
        assert_eq!(
            super::detect_cookies_platform(
                ".google.com\tTRUE\t/\tTRUE\t0\tSID\tabc\n",
                Some(std::path::Path::new("cookies.txt"))
            ),
            Some(super::AccountPlatform::Gemini)
        );
        assert_eq!(
            super::detect_cookies_platform(
                ".google.com\tTRUE\t/\tTRUE\t0\tSID\tabc\n",
                Some(std::path::Path::new("youtube_cookies.txt"))
            ),
            Some(super::AccountPlatform::YouTube)
        );
        assert_eq!(
            super::detect_cookies_platform(
                ".google.com\tTRUE\t/\tTRUE\t0\tSID\tabc\n",
                Some(std::path::Path::new("yt_cookies.txt"))
            ),
            Some(super::AccountPlatform::YouTube)
        );
        assert_eq!(
            super::detect_cookies_platform(
                ".google.com\tTRUE\t/\tTRUE\t0\tSID\tabc\n",
                Some(std::path::Path::new("gemini_cookies.txt"))
            ),
            Some(super::AccountPlatform::Gemini)
        );
        assert_eq!(super::detect_cookies_platform("просто текст", None), None);
    }

    #[test]
    fn gemini_prompt_uses_preview_text_field() {
        let mut settings = super::PublicationSettings::default();
        assert!(super::gemini_preview_text(&settings).is_none());
        settings.tiktok.enabled = true;
        settings.tiktok.description = "Описание не должно попасть на превью".to_owned();
        assert!(super::gemini_preview_text(&settings).is_none());
        settings.preview_text = "  Текст для превью  ".to_owned();
        assert_eq!(
            super::gemini_preview_text(&settings).as_deref(),
            Some("Текст для")
        );
        let prompt = super::gemini_preview_prompt("Текст\nдля превью");
        assert!(prompt.contains("Сгенерируй красивое превью"));
        assert!(prompt.contains("верни готовую картинку"));
        assert!(prompt.contains("Добавь на превью текст: Текст для"));
    }

    #[test]
    fn preview_text_keywords_come_from_first_enabled_platform_or_any_filled_one() {
        let mut settings = super::PublicationSettings::default();
        settings.tiktok.keywords = "Стример".to_owned();
        settings.youtube.keywords = "Фильм".to_owned();
        assert_eq!(
            super::preview_text_keywords(&settings).as_deref(),
            Some("Стример")
        );

        settings.youtube.enabled = true;
        assert_eq!(
            super::preview_text_keywords(&settings).as_deref(),
            Some("Фильм")
        );
        settings.tiktok.enabled = true;
        assert_eq!(
            super::preview_text_keywords(&settings).as_deref(),
            Some("Стример")
        );
        settings.tiktok.keywords.clear();
        assert_eq!(
            super::preview_text_keywords(&settings).as_deref(),
            Some("Фильм")
        );
        settings.youtube.keywords.clear();
        assert!(super::preview_text_keywords(&settings).is_none());
    }

    #[test]
    fn dedicated_preview_keywords_override_platform_keywords() {
        let mut settings = super::PublicationSettings::default();
        assert!(settings.preview_keywords.is_empty());
        settings.preview_keywords = "  Мемы и реакции  ".to_owned();
        settings.tiktok.keywords = "Стример".to_owned();
        settings.youtube.keywords = "Фильм".to_owned();
        assert_eq!(
            super::preview_text_keywords(&settings).as_deref(),
            Some("Мемы и реакции")
        );

        settings.preview_keywords = "   ".to_owned();
        assert_eq!(
            super::preview_text_keywords(&settings).as_deref(),
            Some("Стример")
        );

        let mut part = PartSettings::default();
        part.publication.preview_keywords = "Только для превью".to_owned();
        part.publication.tiktok.keywords = "Для описания".to_owned();
        let saved = part.clone();
        assert_eq!(saved.publication.preview_keywords, "Только для превью");
        assert_eq!(
            super::preview_text_keywords(&saved.publication).as_deref(),
            Some("Только для превью")
        );
    }

    #[test]
    fn generated_text_is_stored_only_in_requested_item_and_slot() {
        let first = item_with_parts(&[1, 2], 3);
        let mut second = QueueItem::default();
        second.path = "second.mp4".to_owned();
        let first_id = first.id;
        let second_id = second.id;
        let mut queue = vec![first, second];

        // Выбран второй ролик: результат для второго слота первого ролика
        // должен лечь только туда и не появиться в выбранном втором ролике.
        let mut selected_parts = queue[1].settings.part_settings.clone();
        assert!(super::store_generated_text(
            &mut queue,
            Some(second_id),
            &mut selected_parts,
            first_id,
            2,
            super::GeneratedTextTarget::Platform(UploadPlatform::TikTok),
            "Описание второй нарезки",
        ));
        assert_eq!(
            queue[0].settings.part_settings[1]
                .publication
                .tiktok
                .description,
            "Описание второй нарезки"
        );
        assert!(queue[0].settings.part_settings[0]
            .publication
            .tiktok
            .description
            .is_empty());
        assert!(selected_parts[0].publication.tiktok.description.is_empty());
        assert!(queue[1].settings.part_settings[0]
            .publication
            .tiktok
            .description
            .is_empty());

        // Для выбранного ролика обновляются и видимая копия, и очередь.
        let mut selected_parts = queue[1].settings.part_settings.clone();
        assert!(super::store_generated_text(
            &mut queue,
            Some(second_id),
            &mut selected_parts,
            second_id,
            0,
            super::GeneratedTextTarget::PreviewText,
            "  Текст для превью  ",
        ));
        assert_eq!(selected_parts[0].publication.preview_text, "Текст для");
        assert_eq!(
            queue[1].settings.part_settings[0].publication.preview_text,
            "Текст для"
        );
        assert!(queue[0].settings.part_settings[1]
            .publication
            .preview_text
            .is_empty());
        assert_eq!(
            queue[0].settings.part_settings[1]
                .publication
                .tiktok
                .description,
            "Описание второй нарезки"
        );

        // Несуществующая нарезка: результат никуда не записывается.
        let mut selected_parts = queue[0].settings.part_settings.clone();
        assert!(!super::store_generated_text(
            &mut queue,
            Some(first_id),
            &mut selected_parts,
            first_id,
            9,
            super::GeneratedTextTarget::Platform(UploadPlatform::YouTube),
            "Лишний результат",
        ));
        assert!(selected_parts
            .iter()
            .all(|part| part.publication.youtube.description.is_empty()));
    }

    #[test]
    fn generated_preview_is_stored_only_in_requested_item_and_slot() {
        let first = item_with_parts(&[1, 2], 3);
        let mut second = QueueItem::default();
        second.path = "second.mp4".to_owned();
        let first_id = first.id;
        let second_id = second.id;
        let mut queue = vec![first, second];
        let preview = "C:/generated-preview.png";

        let mut selected_parts = queue[1].settings.part_settings.clone();
        assert!(super::store_generated_preview(
            &mut queue,
            Some(second_id),
            &mut selected_parts,
            first_id,
            2,
            preview,
        ));
        assert_eq!(
            queue[0].settings.part_settings[1].publication.preview,
            preview
        );
        assert!(queue[0].settings.part_settings[0]
            .publication
            .preview
            .is_empty());
        assert!(selected_parts[0].publication.preview.is_empty());
        assert!(queue[1].settings.part_settings[0]
            .publication
            .preview
            .is_empty());

        let mut selected_parts = queue[1].settings.part_settings.clone();
        assert!(super::store_generated_preview(
            &mut queue,
            Some(second_id),
            &mut selected_parts,
            second_id,
            0,
            preview,
        ));
        assert_eq!(selected_parts[0].publication.preview, preview);
        assert_eq!(
            queue[1].settings.part_settings[0].publication.preview,
            preview
        );
        assert!(queue[0].settings.part_settings[0]
            .publication
            .preview
            .is_empty());
    }

    #[test]
    fn builds_audio_tempo_filter_for_preview_speed() {
        assert_eq!(super::audio_tempo_filter(1.0), None);
        assert_eq!(
            super::audio_tempo_filter(1.5).as_deref(),
            Some("atempo=1.5000")
        );
        assert_eq!(
            super::audio_tempo_filter(2.0).as_deref(),
            Some("atempo=2.0000")
        );
        assert_eq!(
            super::audio_tempo_filter(4.0).as_deref(),
            Some("atempo=2.0,atempo=2.0000")
        );
        assert_eq!(
            super::audio_tempo_filter(5.0).as_deref(),
            Some("atempo=2.0,atempo=2.0,atempo=1.2500")
        );
    }

    #[test]
    fn generated_preview_text_is_trimmed_and_applied_to_shared_preview() {
        let mut settings = super::PublicationSettings::default();
        settings.tiktok.description = "Описание TikTok".to_owned();
        super::apply_generated_text(
            &mut settings,
            super::GeneratedTextTarget::PreviewText,
            "  Стример злится из-за доната  ",
        );
        assert_eq!(settings.preview_text, "Стример злится");
        assert!(!settings.preview_text.contains('#'));
        assert_eq!(settings.tiktok.description, "Описание TikTok");

        super::apply_generated_text(
            &mut settings,
            super::GeneratedTextTarget::Platform(UploadPlatform::YouTube),
            "  Описание YouTube  ",
        );
        assert_eq!(settings.youtube.description, "Описание YouTube");
        assert_eq!(settings.preview_text, "Стример злится");
    }

    #[test]
    fn preview_text_input_and_gemini_are_limited_to_two_words() {
        let mut input = "Слово1 ".to_owned();
        super::clamp_preview_text_input(&mut input);
        assert_eq!(input, "Слово1 ");

        let mut input = "Слово1 Слово2".to_owned();
        super::clamp_preview_text_input(&mut input);
        assert_eq!(input, "Слово1 Слово2");

        let mut input = "Слово1 Слово2 ".to_owned();
        super::clamp_preview_text_input(&mut input);
        assert_eq!(input, "Слово1 Слово2");

        let mut input = "Один два три четыре".to_owned();
        super::clamp_preview_text_input(&mut input);
        assert_eq!(input, "Один два");

        assert_eq!(
            super::limit_preview_text_words("  Стример — в полном шоке  "),
            "Стример"
        );
        assert_eq!(
            super::limit_preview_text_words("  Бешеный   донат, срочно! "),
            "Бешеный донат"
        );
    }

    #[test]
    fn ffplay_args_omit_dn_and_errors_are_formatted_for_log() {
        let path = std::path::Path::new("C:/video/clip.mp4");
        let args: Vec<String> = super::preview_audio_args(path, 12.5, 1.5)
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(!args.iter().any(|arg| arg == "-dn"));
        assert!(args.contains(&"-nodisp".to_owned()));
        assert!(args.contains(&"-vn".to_owned()));
        assert!(args.contains(&"-sn".to_owned()));
        assert!(args.contains(&"-af".to_owned()));
        assert_eq!(args.last().map(String::as_str), Some("C:/video/clip.mp4"));

        assert_eq!(super::format_preview_audio_exit_error(true, ""), None);
        assert!(
            super::format_preview_audio_exit_error(true, "Audio device error")
                .unwrap()
                .contains("Audio device error")
        );
        assert!(super::format_preview_audio_exit_error(false, "").is_some());
    }

    #[test]
    fn preview_text_generation_uses_dedicated_script_without_hashtags() {
        assert_eq!(
            super::generated_text_script(super::GeneratedTextTarget::Platform(
                UploadPlatform::TikTok
            )),
            "generate_description.py"
        );
        assert_eq!(
            super::generated_text_script(super::GeneratedTextTarget::Platform(
                UploadPlatform::YouTube
            )),
            "generate_description.py"
        );
        assert_eq!(
            super::generated_text_script(super::GeneratedTextTarget::PreviewText),
            "generate_preview_text.py"
        );

        let script = include_str!("../scripts/generate_preview_text.py");
        assert!(script.contains("--subtitles-file"));
        assert!(script.contains("--keywords"));
        assert!(script.contains("--output"));
        assert!(!script.contains("FALLBACK_HASHTAGS"));
        assert!(!script.contains("_keyword_hashtags"));
        assert!(!script.contains("#shorts"));
        let path = super::transcription_script_path("generate_preview_text.py").unwrap();
        assert!(path.is_file());
    }

    #[test]
    fn parses_accounts_json_in_object_and_string_forms() {
        let accounts = super::parse_publish_accounts(
            r#"[{"id":"tiktok-1","name":"Иван","cookies":"C:/c/tiktok-1.txt"}, "C:\\cookies\\youtube.txt"]"#,
        );
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0].id, "tiktok-1");
        assert_eq!(accounts[0].name, "Иван");
        assert_eq!(accounts[0].cookies, "C:/c/tiktok-1.txt");
        assert_eq!(accounts[1].name, "youtube");
        assert_eq!(accounts[1].cookies, "C:\\cookies\\youtube.txt");

        let escaped = super::parse_publish_accounts(
            r#"[{"name":"Аккаунт \"1\"","cookies_path":"C:\\path\\file.txt"}]"#,
        );
        assert_eq!(escaped.len(), 1);
        assert_eq!(escaped[0].name, "Аккаунт \"1\"");
        assert_eq!(escaped[0].cookies, "C:\\path\\file.txt");
        assert!(super::parse_publish_accounts("не json").is_empty());
    }

    #[test]
    fn renames_account_keeping_id_and_cookies() {
        let first = test_account(UploadPlatform::TikTok, 1);
        let second = test_account(UploadPlatform::TikTok, 2);
        let mut accounts = vec![first.clone(), second.clone()];

        assert!(super::rename_publish_account_in_list(&mut accounts, &first.id, "   ").is_err());
        assert!(
            super::rename_publish_account_in_list(&mut accounts, &first.id, &second.name).is_err()
        );
        assert_eq!(
            super::rename_publish_account_in_list(&mut accounts, &first.id, &first.name),
            Ok(None)
        );
        assert_eq!(
            super::rename_publish_account_in_list(&mut accounts, &first.id, "  Новое имя  "),
            Ok(Some(first.name.clone()))
        );
        assert_eq!(accounts[0].id, first.id);
        assert_eq!(accounts[0].cookies, first.cookies);
        assert_eq!(accounts[0].name, "Новое имя");
        assert_eq!(accounts[1], second);
    }

    #[test]
    fn publication_builds_one_target_per_selected_account_in_order() {
        let mut settings = super::PublicationSettings::default();
        settings.enabled = true;
        settings.tiktok.enabled = true;
        settings.tiktok.accounts = vec![
            test_account(UploadPlatform::TikTok, 1),
            test_account(UploadPlatform::TikTok, 2),
        ];
        settings.youtube.enabled = true;
        settings.youtube.accounts = vec![
            test_account(UploadPlatform::YouTube, 1),
            test_account(UploadPlatform::YouTube, 2),
        ];
        let targets = settings.targets();
        assert_eq!(targets.len(), 4);
        assert_eq!(targets[0].platform, UploadPlatform::TikTok);
        assert_eq!(targets[0].account_name, "Аккаунт 1");
        assert_eq!(
            targets[0].cookies,
            Some(std::path::PathBuf::from("tiktok-1.txt"))
        );
        assert_eq!(targets[1].account_name, "Аккаунт 2");
        assert_eq!(targets[2].platform, UploadPlatform::YouTube);
        assert_eq!(targets[2].account_name, "Аккаунт 1");
        assert_eq!(targets[3].account_name, "Аккаунт 2");
    }

    #[test]
    fn gemini_accounts_are_not_video_publish_targets() {
        let mut settings = super::PublicationSettings::default();
        settings.enabled = true;
        settings.gemini.enabled = true;
        settings.gemini.accounts = vec![super::PublishAccount {
            id: "gemini-1".to_owned(),
            name: "Gemini".to_owned(),
            cookies: "gemini-1.txt".to_owned(),
        }];
        assert!(settings.targets().is_empty());
        assert!(super::gemini_preview_text(&settings).is_none());

        assert_eq!(
            super::accounts_list_path(super::AccountPlatform::Gemini),
            super::accounts_json_directory().join("gemini.json")
        );
        assert_eq!(
            super::accounts_list_path(super::AccountPlatform::TikTok),
            super::accounts_json_directory().join("tiktok_accounts.json")
        );
        assert_eq!(
            super::accounts_list_path(super::AccountPlatform::YouTube),
            super::accounts_json_directory().join("youtube_accounts.json")
        );
    }

    #[test]
    fn gemini_preview_regeneration_requires_preview_text_and_selected_account() {
        let dir = test_temp_dir("gemini_regenerate_ready");
        let preview = dir.join("preview.png");
        std::fs::write(&preview, b"png").unwrap();
        let mut settings = super::PublicationSettings::default();
        settings.gemini.enabled = true;
        settings.gemini.accounts = vec![super::PublishAccount {
            id: "gemini-1".to_owned(),
            name: "Gemini".to_owned(),
            cookies: "gemini-1.txt".to_owned(),
        }];
        settings.preview_text = "Надпись".to_owned();
        assert!(!super::gemini_preview_regeneration_ready(&settings));

        settings.preview = preview.to_string_lossy().into_owned();
        assert!(super::gemini_preview_regeneration_ready(&settings));

        settings.gemini.accounts.clear();
        assert!(super::selected_gemini_account(&settings).is_none());
        assert!(!super::gemini_preview_regeneration_ready(&settings));

        settings.gemini.accounts = vec![super::PublishAccount {
            id: "gemini-1".to_owned(),
            name: "Gemini".to_owned(),
            cookies: "gemini-1.txt".to_owned(),
        }];
        settings.gemini.enabled = false;
        assert!(super::selected_gemini_account(&settings).is_none());
        assert!(!super::gemini_preview_regeneration_ready(&settings));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gemini_account_selection_keeps_only_one_account() {
        let first = super::PublishAccount {
            id: "gemini-1".to_owned(),
            name: "Первый".to_owned(),
            cookies: "gemini-1.txt".to_owned(),
        };
        let second = super::PublishAccount {
            id: "gemini-2".to_owned(),
            name: "Второй".to_owned(),
            cookies: "gemini-2.txt".to_owned(),
        };
        let mut selected = Vec::new();
        super::update_account_selection(
            super::AccountPlatform::Gemini,
            &mut selected,
            &first,
            true,
        );
        super::update_account_selection(
            super::AccountPlatform::Gemini,
            &mut selected,
            &second,
            true,
        );
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].id, "gemini-2");
        super::update_account_selection(
            super::AccountPlatform::Gemini,
            &mut selected,
            &second,
            false,
        );
        assert!(selected.is_empty());

        let mut tiktok = Vec::new();
        super::update_account_selection(super::AccountPlatform::TikTok, &mut tiktok, &first, true);
        super::update_account_selection(super::AccountPlatform::TikTok, &mut tiktok, &second, true);
        assert_eq!(tiktok.len(), 2);
    }

    #[test]
    fn gemini_preview_payload_carries_preview_prompt_and_account_data_dir() {
        let account = super::PublishAccount {
            id: "gemini-2".to_owned(),
            name: "Gemini 2".to_owned(),
            cookies: "json/accounts/gemini/gemini-2.txt".to_owned(),
        };
        let preview = std::path::Path::new("preview.png");
        let output = std::path::Path::new("temp/previews/preview-gemini-1.png");
        let json =
            super::gemini_preview_payload(&account, preview, "Сделай красивое превью", output);
        assert!(json.contains("\"output_image\""));
        assert!(json.contains("preview-gemini-1.png"));
        assert!(json.contains("\"cookies_path\""));
        assert!(json.contains("gemini-2.txt"));
        assert!(json.contains("\"preview_image\""));
        assert!(json.contains("preview.png"));
        assert!(json.contains("\"prompt\""));
        assert!(json.contains("Сделай красивое превью"));
        assert!(json.contains("\"data_dir\""));
        assert!(json.contains("gemini-2"));
    }

    #[test]
    fn gemini_image_marker_is_parsed() {
        assert_eq!(
            super::parse_gemini_image_marker("GEMINI_IMAGE_SAVED: temp/previews/a.png "),
            Some(std::path::PathBuf::from("temp/previews/a.png"))
        );
        assert_eq!(
            super::parse_gemini_image_marker("GEMINI_IMAGE_SAVED:  "),
            None
        );
        assert_eq!(
            super::parse_gemini_image_marker("[OK] запрос отправлен"),
            None
        );
    }

    #[test]
    fn uploader_payload_isolates_data_dir_per_account() {
        let mut target = super::PublishTarget {
            platform: UploadPlatform::YouTube,
            visibility: PublishVisibility::Public,
            description: "Описание".to_owned(),
            cookies: None,
            account_id: "youtube-2".to_owned(),
            account_name: "Второй".to_owned(),
            add_music: false,
            preview: None,
            preview_background: BackgroundMode::Blur,
        };
        let video = std::path::Path::new("clip.mp4");
        let json = super::uploader_payload(UploadPlatform::YouTube, video, &target);
        assert!(json.contains("\"data_dir\""));
        assert!(json.contains("youtube-2"));

        target.account_id.clear();
        let json = super::uploader_payload(UploadPlatform::YouTube, video, &target);
        assert!(!json.contains("\"data_dir\""));
    }

    #[test]
    fn builds_fullscreen_crop_and_banner_green_key_filters() {
        let fullscreen = super::background_filter(BackgroundMode::Fullscreen, 1920, 1080);
        assert!(fullscreen.contains("scale=1080:1920:force_original_aspect_ratio=increase"));
        assert!(fullscreen.contains("crop=1080:1920"));
        assert!(fullscreen.ends_with("[v0];"));

        let black = super::background_filter(BackgroundMode::Black, 1920, 1080);
        assert!(black.contains("color=c=black:s=1080x1920"));
        let blur = super::background_filter(BackgroundMode::Blur, 1920, 1080);
        assert!(blur.contains("boxblur=20:5"));
        assert_eq!(
            super::background_filter(BackgroundMode::Fullscreen, 1080, 1920),
            super::background_filter(BackgroundMode::Black, 1080, 1920)
        );
        assert_eq!(
            super::background_label(BackgroundMode::Fullscreen),
            "во весь экран"
        );

        assert_eq!(super::banner_green_key_suffix(false), "");
        assert!(super::banner_green_key_suffix(true).contains("colorkey=0x00FF00"));
    }

    #[test]
    fn keys_green_pixels_out_of_banner_preview_only() {
        let rgba = [
            0, 255, 0, 255, // зелёный — прозрачный
            20, 220, 30, 255, // близкий к зелёному — прозрачный
            255, 0, 0, 255, // красный — остаётся
            240, 240, 240, 255, // белый — остаётся
        ];
        let keyed = super::key_green_screen(&rgba);
        assert_eq!(&keyed[3..4], &[0]);
        assert_eq!(&keyed[7..8], &[0]);
        assert_eq!(&keyed[8..12], &[255, 0, 0, 255]);
        assert_eq!(&keyed[12..16], &[240, 240, 240, 255]);
    }

    #[test]
    fn plans_independent_runs_and_assigns_the_tail_to_the_last_tab() {
        let mut first = ZalipalkaRun::default();
        first.params.restart_secs = 30;
        let mut second = first.clone();
        second.params.restart_secs = 60;

        assert_eq!(
            plan_zalipalka_runs(100.0, &[first.clone(), second]),
            [(0.0, 30.0), (30.0, 60.0), (90.0, 10.0)]
        );

        let capped = plan_zalipalka_runs(10_000.0, &[first]);
        assert_eq!(capped.len(), MAX_ZALIPALKA_RUNS);
        assert_eq!(capped.last(), Some(&(1_770.0, 8_230.0)));
    }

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
    fn retains_the_newest_log_lines_with_a_trailing_newline() {
        let contents = (1..=10_001)
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let retained = retain_recent_log_lines(&contents, 9_999);
        let lines = retained.lines().collect::<Vec<_>>();

        assert_eq!(lines.len(), 9_999);
        assert_eq!(lines.first(), Some(&"3"));
        assert_eq!(lines.last(), Some(&"10001"));
        assert!(retained.ends_with('\n'));
    }

    #[test]
    fn retains_no_log_lines_when_limit_is_zero() {
        assert_eq!(retain_recent_log_lines("one\ntwo\n", 0), "");
    }

    #[test]
    #[ignore = "требует установленный FFmpeg"]
    fn reports_monotonic_progress_with_step_logs() {
        use std::process::Command as Cmd;

        let dir = test_temp_dir(&format!("vs-progress-{}", std::process::id()));
        let source = dir.join("progress.mp4");
        let status = Cmd::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x240:rate=30:duration=6",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=6",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success());

        let settings = PartSettings {
            header: "ЗАГОЛОВОК".into(),
            footer: "ПОДВАЛ".into(),
            speed: 2.0,
            ..PartSettings::default()
        };
        let config = JobConfig {
            input: source,
            banner: None,
            output: dir.clone(),
            parts: 2,
            selected_part: 0,
            segments_total: 2,
            cuts: Vec::new(),
            part_settings: vec![settings.clone(), settings],
            subtitle_cues: Vec::new(),
            publish: Vec::new(),
            temp_output: false,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let export = super::process_video(config, &tx).unwrap();
        drop(tx);
        assert!(export.join("progress_part_1.mp4").is_file());

        let mut last = 0.0f32;
        let mut values = Vec::new();
        let mut logs = Vec::new();
        for message in rx.iter() {
            match message {
                WorkerMessage::Progress(value) => {
                    assert!(value >= last, "прогресс пошёл назад: {last} -> {value}");
                    last = value;
                    values.push(value);
                }
                WorkerMessage::Log(line) => logs.push(line),
                _ => {}
            }
        }
        assert!((last - 1.0).abs() < 1e-6, "финальный прогресс {last}");
        assert!(
            values.len() >= 3,
            "слишком мало обновлений: {}",
            values.len()
        );
        for expected in [
            "вертикальный формат, фон",
            "накладываю заголовок и подвал",
            "ускоряю до 2.0×",
            "Сохранено:",
        ] {
            assert!(
                logs.iter().any(|line| line.contains(expected)),
                "нет записи «{expected}» в логах: {logs:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "требует установленный FFmpeg"]
    fn renders_centre_text_only_for_the_slot_of_the_selected_part() {
        use std::process::Command as Cmd;

        let dir = test_temp_dir(&format!("vs-centre-{}", std::process::id()));
        let source = dir.join("centre.mp4");
        let status = Cmd::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg("color=c=black:size=320x240:rate=30:duration=6")
            .args(["-c:v", "libx264", "-pix_fmt", "yuv420p"])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success());

        // Из трёх нарезок осталась только третья: она должна дать файл
        // `_part_3` и взять последнюю треть исходного видео.
        let settings = PartSettings {
            slot: 2,
            center: "ЦЕНТР".into(),
            ..PartSettings::default()
        };
        let config = JobConfig {
            input: source,
            banner: None,
            output: dir.clone(),
            parts: 1,
            selected_part: 0,
            segments_total: 3,
            cuts: Vec::new(),
            part_settings: vec![settings],
            subtitle_cues: Vec::new(),
            publish: Vec::new(),
            temp_output: false,
        };
        let (tx, _rx) = std::sync::mpsc::channel();
        let export = super::process_video(config, &tx).unwrap();
        let output = export.join("centre_part_3.mp4");
        assert!(output.is_file());
        assert!(!export.join("centre_part_1.mp4").exists());

        let duration = super::probe_duration(&output).unwrap();
        assert!((duration - 2.0).abs() < 0.2, "длительность {duration}");

        // Кадр из середины: в центре экрана есть белые пиксели надписи.
        let frame = dir.join("frame.png");
        let status = Cmd::new("ffmpeg")
            .args(["-v", "error", "-y", "-ss", "1", "-i"])
            .arg(&output)
            .args(["-frames:v", "1", "-vf", "crop=1080:300:0:810,format=gray"])
            .arg(&frame)
            .status()
            .unwrap();
        assert!(status.success());
        let decoded = image::open(&frame).unwrap().to_luma8();
        let bright = decoded.pixels().filter(|pixel| pixel.0[0] > 200).count();
        assert!(bright > 200, "надпись по центру не найдена: {bright}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn places_footer_above_the_fitted_banner_or_bottom_margin() {
        assert_eq!(footer_bottom_y(None), 1922.0);
        assert!((footer_bottom_y(Some((1600, 900))) - 1314.5).abs() < 0.01);
        assert_eq!(footer_bottom_y(Some((300, 200))), 1722.0);
    }

    #[test]
    fn fixes_subtitles_at_thirteen_hundred_sixty_pixels_from_the_top() {
        assert_eq!(SUBTITLE_TOP_Y, 1360.0);
    }

    #[test]
    fn spaces_subtitle_lines_by_a_constant_baseline_distance() {
        assert_eq!(
            subtitle_line_baseline(SUBTITLE_TOP_Y, 0),
            SUBTITLE_TOP_Y + SUBTITLE_BASELINE_OFFSET
        );
        assert_eq!(
            subtitle_line_baseline(SUBTITLE_TOP_Y, 1),
            SUBTITLE_TOP_Y + SUBTITLE_BASELINE_OFFSET + SUBTITLE_LINE_HEIGHT
        );
        assert_eq!(
            subtitle_line_baseline(SUBTITLE_TOP_Y, 2),
            SUBTITLE_TOP_Y + SUBTITLE_BASELINE_OFFSET + 2.0 * SUBTITLE_LINE_HEIGHT
        );
    }

    #[test]
    fn preview_banner_fits_without_upscaling_and_stays_bottom_aligned() {
        let screen = Rect::from_min_max(pos2(10.0, 20.0), pos2(118.0, 212.0));

        let large_banner = fitted_banner_preview_rect(screen, Vec2::new(1600.0, 900.0));
        assert!((large_banner.width() - 108.0).abs() < 0.01);
        assert!((large_banner.bottom() - screen.bottom()).abs() < 0.01);

        let small_banner = fitted_banner_preview_rect(screen, Vec2::new(300.0, 200.0));
        assert!((small_banner.width() - 30.0).abs() < 0.01);
        assert!((small_banner.bottom() - screen.bottom()).abs() < 0.01);
    }

    #[test]
    fn centered_preview_banner_is_placed_in_the_screen_center() {
        let screen = Rect::from_min_max(pos2(10.0, 20.0), pos2(118.0, 212.0));

        let large_banner = centered_banner_preview_rect(screen, Vec2::new(1600.0, 900.0));
        assert!((large_banner.width() - 108.0).abs() < 0.01);
        assert!((large_banner.center().x - screen.center().x).abs() < 0.01);
        assert!((large_banner.center().y - screen.center().y).abs() < 0.01);

        let small_banner = centered_banner_preview_rect(screen, Vec2::new(300.0, 200.0));
        assert!((small_banner.width() - 30.0).abs() < 0.01);
        assert!((small_banner.center() - screen.center()).length() < 0.01);
    }

    #[test]
    fn banner_output_size_fits_without_upscaling() {
        assert_eq!(fitted_banner_output_size((1920, 1080)), (1080, 608));
        assert_eq!(fitted_banner_output_size((640, 360)), (640, 360));
        assert_eq!(fitted_banner_output_size((300, 200)), (300, 200));
    }

    #[test]
    fn detects_still_image_banners() {
        assert!(is_still_image(std::path::Path::new("banner.PNG")));
        assert!(is_still_image(std::path::Path::new("banner.jpeg")));
        assert!(!is_still_image(std::path::Path::new("banner.mov")));
        assert!(!is_still_image(std::path::Path::new("banner.gif")));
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
    fn wraps_subtitles_at_word_boundaries_and_splits_very_long_words() {
        assert_eq!(
            wrap_subtitle_text("123456789012345678901234567890 abcdefghi"),
            ["123456789012345678901234567890 abcdefghi"]
        );
        assert_eq!(
            wrap_subtitle_text("123456789012345678901234567890 abcdefghij"),
            ["123456789012345678901234567890", "abcdefghij"]
        );

        let long_word = "я".repeat(41);
        let wrapped = wrap_subtitle_text(&long_word);
        assert_eq!(wrapped, ["я".repeat(30), "я".repeat(11)]);
    }

    #[test]
    fn parses_srt_cues_for_plain_text_rendering() {
        let input = "\u{feff}1\r\n00:00:01,250 --> 00:00:02,750\r\n<i>Привет</i>\r\n\r\n";
        assert_eq!(
            parse_srt_cues(input),
            [SubtitleCue {
                start: 1.25,
                end: 2.75,
                text: "Привет".to_owned(),
            }]
        );
    }

    #[test]
    fn parses_ass_cues_and_strips_ass_style_markup() {
        let input =
            "[Events]\nDialogue: 0,0:00:01.20,0:00:03.40,Default,,0,0,0,,{\\i1}Привет\\Nмир{\\i0}";
        assert_eq!(
            parse_ass_cues(input),
            [SubtitleCue {
                start: 1.2,
                end: 3.4,
                text: "Привет\nмир".to_owned(),
            }]
        );
    }

    #[test]
    fn converts_custom_colors_to_ffmpeg_format() {
        let color = Color32::from_rgb(0x12, 0x34, 0x56);
        assert_eq!(color_to_ffmpeg(color), "0x123456@1.000");
        let translucent = Color32::from_rgba_unmultiplied(0x10, 0x30, 0x50, 128);
        assert_eq!(color_to_ffmpeg(translucent), "0x113151@0.502");
    }

    #[test]
    fn clips_cues_to_each_part() {
        let cues = [
            SubtitleCue {
                start: 9.0,
                end: 11.5,
                text: "Привет".to_owned(),
            },
            SubtitleCue {
                start: 14.0,
                end: 16.0,
                text: "Мир".to_owned(),
            },
            SubtitleCue {
                start: 20.0,
                end: 21.0,
                text: "Позже".to_owned(),
            },
        ];
        assert_eq!(
            clip_cues(&cues, 10.0, 5.0),
            [
                SubtitleCue {
                    start: 0.0,
                    end: 1.5,
                    text: "Привет".to_owned(),
                },
                SubtitleCue {
                    start: 4.0,
                    end: 5.0,
                    text: "Мир".to_owned(),
                },
            ]
        );
        assert!(clip_cues(&cues, 30.0, 5.0).is_empty());
    }

    #[test]
    fn decodes_zalipalka_preset_gifs() {
        use super::zalipalki;

        for preset in zalipalki::PRESETS {
            let frames =
                zalipalki::decode_gif(preset.kind, 32).expect("GIF пресета должен читаться");
            assert!(frames.len() > 1, "в GIF пресета нет анимации");
            assert!(
                frames.iter().all(|frame| frame.rgba.len() == 32 * 32 * 4),
                "кадры GIF должны быть приведены к размеру миниатюры"
            );
        }
    }

    #[test]
    #[ignore = "требует установленный FFmpeg"]
    fn renders_zalipalka_as_separate_configured_runs() {
        use super::zalipalki::{self, export::RunSpec};

        let dir = test_temp_dir(&format!("vs-zalipalka-runs-{}", std::process::id()));
        let output = dir.join("runs.mp4");
        let runs = [
            RunSpec {
                kind: super::ZalipalkaKind::Dome,
                params: super::ZalipalkaParams::defaults(super::ZalipalkaKind::Dome),
                palette: zalipalki::preset(super::ZalipalkaKind::Dome).palette,
                seed: 11,
                seconds: 0.7,
            },
            RunSpec {
                kind: super::ZalipalkaKind::Coil,
                params: super::ZalipalkaParams::defaults(super::ZalipalkaKind::Coil),
                palette: zalipalki::preset(super::ZalipalkaKind::Coil).palette,
                seed: 22,
                seconds: 0.7,
            },
        ];
        let mut last_progress = 0.0;
        zalipalki::export::render_clip_runs(&output, &runs, 64, 15, &mut |progress| {
            last_progress = progress
        })
        .unwrap();

        assert!(output.is_file(), "нет результата: {}", output.display());
        assert_eq!(last_progress, 1.0);
        let duration = super::probe_duration(&output).unwrap();
        assert!(
            (duration - 1.4).abs() < 0.2,
            "ожидалось около 1.4 секунды, получено {duration}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn places_zalipalka_overlay_third_width_centered_above_bottom_margin() {
        let screen = Rect::from_min_max(pos2(10.0, 20.0), pos2(118.0, 212.0));
        let overlay = zalipalka_preview_rect(screen);

        assert!((overlay.width() - 36.0).abs() < 0.01);
        assert!((overlay.height() - 36.0).abs() < 0.01);
        assert!((overlay.center().x - screen.center().x).abs() < 0.01);
        let margin = screen.height() * ZALIPALKA_BOTTOM_MARGIN_SHARE;
        assert!((screen.bottom() - overlay.bottom() - margin).abs() < 0.01);
    }

    #[test]
    #[ignore = "требует установленный FFmpeg"]
    fn renders_zalipalka_over_a_whole_part() {
        use std::process::Command as Cmd;

        let dir = test_temp_dir(&format!("vs-zalipalka-{}", std::process::id()));
        let source = dir.join("source.mp4");
        let status = Cmd::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=green:size=320x240:rate=30:duration=2",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success());

        let settings = PartSettings {
            zalipalki: ZalipalkiSettings {
                enabled: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let config = JobConfig {
            input: source,
            banner: None,
            output: dir.clone(),
            parts: 1,
            selected_part: 0,
            segments_total: 1,
            cuts: Vec::new(),
            part_settings: vec![settings],
            subtitle_cues: Vec::new(),
            publish: Vec::new(),
            temp_output: false,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let export = super::process_video(config, &tx).unwrap();
        drop(tx);
        for _ in rx.iter() {}

        let output = export.join("source_edited.mp4");
        assert!(output.is_file(), "нет результата: {}", output.display());
        let duration = super::probe_duration(&output).unwrap();
        assert!(
            (duration - 2.0).abs() < 0.35,
            "ожидалось около 2 секунд, получено {duration}"
        );

        let sample = |crop: &str| -> [u8; 3] {
            let frame = Cmd::new("ffmpeg")
                .args(["-v", "error", "-ss", "1", "-i"])
                .arg(&output)
                .args([
                    "-vf",
                    &format!("crop={crop},scale=1:1,format=rgb24"),
                    "-frames:v",
                    "1",
                    "-f",
                    "rawvideo",
                    "pipe:1",
                ])
                .output()
                .unwrap();
            assert_eq!(frame.stdout.len(), 3, "FFmpeg не вернул пиксель");
            [frame.stdout[0], frame.stdout[1], frame.stdout[2]]
        };
        let top = sample("540:540:270:100");
        let bottom = sample("540:540:270:1342");
        assert!(
            top[1] > 100 && top[0] < 40 && top[2] < 40,
            "верх кадра должен остаться зелёным: {top:?}"
        );
        assert!(
            bottom[1] < 100 || bottom[0] > 40 || bottom[2] > 40,
            "в нижней части должна быть наложена залипалка: {bottom:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "требует установленный FFmpeg"]
    fn renders_center_pause_banner_once_and_freezes_the_video() {
        use std::process::Command as Cmd;

        let dir = test_temp_dir(&format!("vs-pause-banner-{}", std::process::id()));
        let source = dir.join("source.mp4");
        let banner = dir.join("banner.mp4");
        let status = Cmd::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=white:size=640x360:rate=30:duration=4,drawbox=x=0:y=0:w=60:h=360:color=black:t=fill",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=4",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success());
        let status = Cmd::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:size=640x360:rate=30:duration=1.5",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:duration=1.5",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&banner)
            .status()
            .unwrap();
        assert!(status.success());

        let settings = PartSettings {
            banner_mode: super::BannerMode::CenterPause,
            ..Default::default()
        };
        let config = JobConfig {
            input: source,
            banner: Some(banner),
            output: dir.clone(),
            parts: 1,
            selected_part: 0,
            segments_total: 1,
            cuts: Vec::new(),
            part_settings: vec![settings],
            subtitle_cues: Vec::new(),
            publish: Vec::new(),
            temp_output: false,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let export = super::process_video(config, &tx).unwrap();
        drop(tx);
        for _ in rx.iter() {}

        let output = export.join("source_edited.mp4");
        assert!(output.is_file(), "нет результата: {}", output.display());
        let duration = super::probe_duration(&output).unwrap();
        assert!(
            (duration - 5.5).abs() < 0.4,
            "ожидалось около 5.5 секунд (4 с видео + 1.5 с паузы), получено {duration}"
        );
        assert!(
            super::has_audio(&output).unwrap(),
            "звук баннера должен попасть в результат"
        );

        let sample = |crop: &str, time: &str| -> [u8; 3] {
            let frame = Cmd::new("ffmpeg")
                .args(["-v", "error", "-ss", time, "-i"])
                .arg(&output)
                .args([
                    "-vf",
                    &format!("crop={crop},scale=1:1,format=rgb24"),
                    "-frames:v",
                    "1",
                    "-f",
                    "rawvideo",
                    "pipe:1",
                ])
                .output()
                .unwrap();
            assert_eq!(frame.stdout.len(), 3, "FFmpeg не вернул пиксель");
            [frame.stdout[0], frame.stdout[1], frame.stdout[2]]
        };
        let before = sample("60:60:510:930", "1.0");
        assert!(
            before[0] > 200 && before[1] > 200 && before[2] > 200,
            "до появления баннера кадр должен быть исходным: {before:?}"
        );
        let during = sample("60:60:510:930", "2.6");
        assert!(
            during[0] > 100 && during[1] < 60 && during[2] < 60,
            "во время паузы в центре должен быть баннер: {during:?}"
        );
        let edge_before = sample("2:2:94:900", "1.0");
        assert!(
            edge_before[0] < 50 && edge_before[1] < 50 && edge_before[2] < 50,
            "до появления баннера видео не должно быть размыто: {edge_before:?}"
        );
        let edge = sample("2:2:94:900", "2.6");
        assert!(
            edge[0] > 50 && edge[1] > 50 && edge[2] > 50,
            "во время баннера видео за его пределами должно быть размыто: {edge:?}"
        );
        let after = sample("60:60:510:930", "4.6");
        assert!(
            after[0] > 200 && after[1] > 200 && after[2] > 200,
            "после баннера видео должно продолжиться: {after:?}"
        );
        let edge_after = sample("2:2:94:900", "4.6");
        assert!(
            edge_after[0] < 50 && edge_after[1] < 50 && edge_after[2] < 50,
            "после баннера видео больше не должно быть размыто: {edge_after:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "требует установленный FFmpeg"]
    fn renders_center_pause_banner_after_speed_up() {
        use std::process::Command as Cmd;

        let dir = test_temp_dir(&format!("vs-pause-banner-speed-{}", std::process::id()));
        let source = dir.join("source.mp4");
        let banner = dir.join("banner.mp4");
        let status = Cmd::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=green:size=640x360:rate=30:duration=4",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success());
        let status = Cmd::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:size=640x360:rate=30:duration=1",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=660:duration=1",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&banner)
            .status()
            .unwrap();
        assert!(status.success());

        let settings = PartSettings {
            banner_mode: super::BannerMode::CenterPause,
            speed: 2.0,
            ..Default::default()
        };
        let config = JobConfig {
            input: source,
            banner: Some(banner),
            output: dir.clone(),
            parts: 1,
            selected_part: 0,
            segments_total: 1,
            cuts: Vec::new(),
            part_settings: vec![settings],
            subtitle_cues: Vec::new(),
            publish: Vec::new(),
            temp_output: false,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let export = super::process_video(config, &tx).unwrap();
        drop(tx);
        for _ in rx.iter() {}

        let output = export.join("source_edited.mp4");
        assert!(output.is_file(), "нет результата: {}", output.display());
        let duration = super::probe_duration(&output).unwrap();
        assert!(
            (duration - 3.0).abs() < 0.35,
            "ожидалось около 3 секунд (4 с / 2 + 1 с паузы), получено {duration}"
        );
        assert!(
            super::has_audio(&output).unwrap(),
            "звук баннера должен попасть в результат даже без звука в исходнике"
        );
        let mean_volume = |start: &str, len: &str| -> f64 {
            let out = Cmd::new("ffmpeg")
                .args(["-hide_banner", "-ss", start, "-t", len, "-i"])
                .arg(&output)
                .args(["-vn", "-af", "volumedetect", "-f", "null", "-"])
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            stderr
                .lines()
                .find_map(|line| {
                    let rest = line.split("mean_volume:").nth(1)?;
                    let value = rest.trim().trim_end_matches("dB").trim();
                    if value.starts_with("-inf") {
                        Some(f64::NEG_INFINITY)
                    } else {
                        value.parse::<f64>().ok()
                    }
                })
                .expect("volumedetect не вернул mean_volume")
        };
        let before = mean_volume("0.05", "0.7");
        assert!(
            before < -60.0,
            "до появления баннера звука быть не должно: {before} dB"
        );
        let during = mean_volume("1.15", "0.7");
        assert!(
            during > -40.0,
            "звук баннера должен звучать во время его показа: {during} dB"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "требует установленный FFmpeg"]
    fn renders_bottom_looped_banner_with_audio() {
        use std::process::Command as Cmd;

        let dir = test_temp_dir(&format!("vs-bottom-banner-{}", std::process::id()));
        let source = dir.join("source.mp4");
        let banner = dir.join("banner.mp4");
        let status = Cmd::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=green:size=640x360:rate=30:duration=4",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success());
        let status = Cmd::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:size=640x360:rate=30:duration=0.5",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=550:duration=0.5",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&banner)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "banner ffmpeg: {}",
            String::from_utf8_lossy(&status.stderr)
        );

        let settings = PartSettings {
            banner_mode: super::BannerMode::LoopBottom,
            speed: 2.0,
            ..Default::default()
        };
        let config = JobConfig {
            input: source,
            banner: Some(banner),
            output: dir.clone(),
            parts: 1,
            selected_part: 0,
            segments_total: 1,
            cuts: Vec::new(),
            part_settings: vec![settings],
            subtitle_cues: Vec::new(),
            publish: Vec::new(),
            temp_output: false,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let export = super::process_video(config, &tx).unwrap();
        drop(tx);
        for _ in rx.iter() {}

        let output = export.join("source_edited.mp4");
        assert!(output.is_file(), "нет результата: {}", output.display());
        let duration = super::probe_duration(&output).unwrap();
        assert!(
            (duration - 2.0).abs() < 0.35,
            "внизу баннер не должен удлинять ролик: {duration}"
        );
        assert!(
            super::has_audio(&output).unwrap(),
            "звук зацикленного баннера должен попасть в результат"
        );

        let sample = |crop: &str| -> [u8; 3] {
            let frame = Cmd::new("ffmpeg")
                .args(["-v", "error", "-ss", "1", "-i"])
                .arg(&output)
                .args([
                    "-vf",
                    &format!("crop={crop},scale=1:1,format=rgb24"),
                    "-frames:v",
                    "1",
                    "-f",
                    "rawvideo",
                    "pipe:1",
                ])
                .output()
                .unwrap();
            assert_eq!(frame.stdout.len(), 3, "FFmpeg не вернул пиксель");
            [frame.stdout[0], frame.stdout[1], frame.stdout[2]]
        };
        let bottom = sample("60:60:510:1600");
        assert!(
            bottom[0] > 100 && bottom[1] < 60 && bottom[2] < 60,
            "внизу должен быть баннер: {bottom:?}"
        );
        let center = sample("60:60:510:930");
        assert!(
            center[1] > 100 && center[0] < 40 && center[2] < 40,
            "центр не должен перекрываться баннером: {center:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "требует установленный FFmpeg"]
    fn renders_fullscreen_crop_and_removes_green_banner_background() {
        use std::process::Command as Cmd;

        let dir = test_temp_dir(&format!("vs-fullscreen-key-{}", std::process::id()));
        let source = dir.join("source.mp4");
        let banner = dir.join("banner.mp4");
        let status = Cmd::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:size=640x360:rate=30:duration=2,drawbox=x=300:y=0:w=40:h=360:color=red:t=fill",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success());
        let status = Cmd::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=0x00FF00:size=640x360:rate=30:duration=2,drawbox=x=0:y=0:w=320:h=360:color=red:t=fill",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&banner)
            .status()
            .unwrap();
        assert!(status.success());

        let settings = PartSettings {
            background: BackgroundMode::Fullscreen,
            banner_mode: super::BannerMode::LoopBottom,
            banner_remove_green: true,
            ..Default::default()
        };
        let config = JobConfig {
            input: source,
            banner: Some(banner),
            output: dir.clone(),
            parts: 1,
            selected_part: 0,
            segments_total: 1,
            cuts: Vec::new(),
            part_settings: vec![settings],
            subtitle_cues: Vec::new(),
            publish: Vec::new(),
            temp_output: false,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let export = super::process_video(config, &tx).unwrap();
        drop(tx);
        for _ in rx.iter() {}

        let output = export.join("source_edited.mp4");
        assert!(output.is_file(), "нет результата: {}", output.display());
        let frame = Cmd::new("ffmpeg")
            .args(["-v", "error", "-ss", "1", "-i"])
            .arg(&output)
            .args([
                "-vf",
                "scale=1080:1920,format=rgb24",
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .output()
            .unwrap();
        assert_eq!(frame.stdout.len(), 1080 * 1920 * 3);
        let pixel = |x: usize, y: usize| -> [u8; 3] {
            let offset = (y * 1080 + x) * 3;
            [
                frame.stdout[offset],
                frame.stdout[offset + 1],
                frame.stdout[offset + 2],
            ]
        };
        let center = pixel(540, 200);
        assert!(
            center[0] > 180 && center[1] < 70 && center[2] < 70,
            "в центре должен остаться красный участок исходника: {center:?}"
        );
        let edge = pixel(40, 200);
        assert!(
            edge[2] > 120 && edge[0] < 80 && edge[1] < 80,
            "по краям должен остаться синий участок исходника: {edge:?}"
        );
        let banner_red = pixel(300, 1700);
        assert!(
            banner_red[0] > 150 && banner_red[1] < 80 && banner_red[2] < 80,
            "непрозрачная часть баннера должна остаться: {banner_red:?}"
        );
        let keyed = pixel(700, 1700);
        assert!(
            keyed[2] > 120 && keyed[0] < 80 && keyed[1] < 80,
            "на месте зелёного фона баннера должно быть видно видео: {keyed:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cuts_reduce_effective_duration_and_shift_split() {
        // 10 минут исходника, вырезаны 2 минуты (2:00–4:00) → 8 минут.
        let cuts = [CutRange {
            start: 120.0,
            end: 240.0,
        }];
        let effective = effective_duration(600.0, &cuts);
        assert!((effective - 480.0).abs() < 1e-6);
        let (first_start, first_len) = segment_range(effective, 0, 2);
        let (second_start, second_len) = segment_range(effective, 1, 2);
        assert!((first_start - 0.0).abs() < 1e-6);
        assert!((first_len - 240.0).abs() < 1e-6);
        assert!((second_start - 240.0).abs() < 1e-6);
        assert!((second_len - 240.0).abs() < 1e-6);
        // Границы нарезок переводятся во время исходника в обход вырезанного.
        assert!((effective_to_source_time(600.0, &cuts, 0.0) - 0.0).abs() < 1e-6);
        assert!((effective_to_source_time(600.0, &cuts, 120.0) - 120.0).abs() < 1e-6);
        assert!((effective_to_source_time(600.0, &cuts, 240.0) - 360.0).abs() < 1e-6);
        assert!((effective_to_source_time(600.0, &cuts, 480.0) - 600.0).abs() < 1e-6);
    }

    #[test]
    fn kept_ranges_merge_overlapping_cuts_and_clip_to_source() {
        let cuts = [
            CutRange {
                start: 50.0,
                end: 100.0,
            },
            CutRange {
                start: 80.0,
                end: 120.0,
            },
            CutRange {
                start: 200.0,
                end: 250.0,
            },
            // Выходит за пределы исходника и обрезается по его длительности.
            CutRange {
                start: 280.0,
                end: 400.0,
            },
        ];
        let kept = kept_ranges(300.0, &cuts);
        assert_eq!(kept.len(), 3);
        assert!((kept[0].0 - 0.0).abs() < 1e-6 && (kept[0].1 - 50.0).abs() < 1e-6);
        assert!((kept[1].0 - 120.0).abs() < 1e-6 && (kept[1].1 - 200.0).abs() < 1e-6);
        assert!((kept[2].0 - 250.0).abs() < 1e-6 && (kept[2].1 - 280.0).abs() < 1e-6);
        assert!((effective_duration(300.0, &cuts) - 160.0).abs() < 1e-6);
        // Слишком короткие и пустые вырезания игнорируются.
        let tiny = [CutRange {
            start: 10.0,
            end: 10.02,
        }];
        assert!((effective_duration(300.0, &tiny) - 300.0).abs() < 1e-6);
        assert!(CutRange {
            start: 20.0,
            end: 10.0
        }
        .normalized(300.0)
        .is_none());
    }

    #[test]
    fn subtitle_cues_remap_through_cuts() {
        let cues = [
            SubtitleCue {
                start: 0.0,
                end: 5.0,
                text: "до".to_owned(),
            },
            SubtitleCue {
                start: 42.0,
                end: 44.0,
                text: "внутри".to_owned(),
            },
            SubtitleCue {
                start: 46.0,
                end: 52.0,
                text: "через границу".to_owned(),
            },
            SubtitleCue {
                start: 57.0,
                end: 60.0,
                text: "после".to_owned(),
            },
        ];
        let cuts = [CutRange {
            start: 40.0,
            end: 50.0,
        }];
        let mapped = map_cues_through_cuts(&cues, &cuts, 100.0);
        assert_eq!(mapped.len(), 3);
        assert!(mapped.iter().all(|cue| cue.text != "внутри"));
        // Реплика 46–52 обрезается до 50–52 и сдвигается на 10 секунд.
        assert!((mapped[1].start - 40.0).abs() < 1e-6);
        assert!((mapped[1].end - 42.0).abs() < 1e-6);
        // Реплика 57–60 сдвигается на длину вырезанного участка.
        assert!((mapped[2].start - 47.0).abs() < 1e-6);
        assert!((mapped[2].end - 50.0).abs() < 1e-6);
        // Без вырезаний субтитры не меняются.
        assert_eq!(map_cues_through_cuts(&cues, &[], 100.0), cues.to_vec());
    }

    #[test]
    fn timecodes_parse_and_format() {
        assert_eq!(parse_timecode("0:00"), Some(0.0));
        assert_eq!(parse_timecode("1:30"), Some(90.0));
        assert_eq!(parse_timecode("1:02:03"), Some(3723.0));
        assert_eq!(parse_timecode(" 45 "), Some(45.0));
        assert_eq!(parse_timecode("1,5"), Some(1.5));
        assert_eq!(parse_timecode(""), None);
        assert_eq!(parse_timecode("abc"), None);
        assert_eq!(parse_timecode("-5"), None);
        assert_eq!(parse_timecode("1:2:3:4"), None);
        assert_eq!(format_timecode(90.0), "1:30");
        assert_eq!(format_timecode(3723.0), "1:02:03");
        assert_eq!(format_timecode(-3.0), "0:00");
    }

    #[test]
    fn cut_time_inputs_clamp_to_video_length() {
        let mut value = "10:00".to_owned();
        clamp_timecode_input(&mut value, 90.0);
        assert_eq!(value, "1:30");
        // Ровно длительность видео разрешена.
        let mut equal = "1:30".to_owned();
        clamp_timecode_input(&mut equal, 90.0);
        assert_eq!(equal, "1:30");
        let mut smaller = "0:45".to_owned();
        clamp_timecode_input(&mut smaller, 90.0);
        assert_eq!(smaller, "0:45");
        // Недописанное значение не трогаем, пока оно не разбирается как время.
        let mut partial = "1:".to_owned();
        clamp_timecode_input(&mut partial, 90.0);
        assert_eq!(partial, "1:");
    }

    #[test]
    fn qwen_intro_segments_parse_multiple_ranges_and_none() {
        assert_eq!(
            parse_qwen_intro_segments("none\n").unwrap(),
            Vec::<CutRange>::new()
        );
        assert_eq!(
            parse_qwen_intro_segments("45.000 90.000\n10.000 25.500\n10.000 25.500\n").unwrap(),
            vec![
                CutRange {
                    start: 10.0,
                    end: 25.5,
                },
                CutRange {
                    start: 45.0,
                    end: 90.0,
                },
            ]
        );
        assert!(parse_qwen_intro_segments("10 20 30").is_err());
    }

    #[test]
    fn qwen_intro_warnings_are_split_from_segments() {
        let answer =
            "0.000 5.000\n# Не хватило токенов (n_ctx=16384) на 8 кадр(ов)\n# сбой запроса\n";
        assert_eq!(
            parse_qwen_intro_segments(answer).unwrap(),
            vec![CutRange {
                start: 0.0,
                end: 5.0,
            }]
        );
        assert_eq!(
            parse_qwen_intro_warnings(answer),
            vec![
                "Не хватило токенов (n_ctx=16384) на 8 кадр(ов)".to_owned(),
                "сбой запроса".to_owned(),
            ]
        );
        // Только предупреждения: отрезков нет, но предупреждения не теряются.
        let only_warnings = "none\n# сбой запроса\n";
        assert!(parse_qwen_intro_segments(only_warnings).unwrap().is_empty());
        assert_eq!(parse_qwen_intro_warnings(only_warnings).len(), 1);
        assert!(parse_qwen_intro_warnings("none\n").is_empty());
    }

    #[test]
    fn duplicate_cut_ranges_are_detected_and_overlaps_are_not() {
        let intro = CutRange {
            start: 0.0,
            end: 30.0,
        };
        assert!(cut_ranges_equal(intro, intro));
        assert!(cut_ranges_equal(
            CutRange {
                start: 10.0,
                end: 20.0,
            },
            CutRange {
                start: 10.0,
                end: 20.0,
            }
        ));
        assert!(!cut_ranges_equal(
            CutRange {
                start: 10.0,
                end: 20.0,
            },
            CutRange {
                start: 15.0,
                end: 25.0,
            }
        ));
    }

    #[test]
    fn new_cut_merges_with_existing_gray_segments() {
        let existing = [
            CutRange {
                start: 10.0,
                end: 20.0,
            },
            CutRange {
                start: 30.0,
                end: 40.0,
            },
        ];
        let cut = |start: f64, end: f64| CutRange { start, end };
        // Точка не сдвинулась или сдвинулась слишком мало.
        assert_eq!(
            merge_new_cut(&existing, 5.0, 5.0, 100.0),
            Err(NewCutError::TooShort)
        );
        assert_eq!(
            merge_new_cut(&existing, 5.0, 5.03, 100.0),
            Err(NewCutError::TooShort)
        );
        // Начало до серой зоны, конец внутри неё: всё пространство до конца зоны серое.
        assert_eq!(
            merge_new_cut(&existing, 5.0, 12.0, 100.0),
            Ok((cut(5.0, 20.0), vec![0]))
        );
        assert_eq!(
            merge_new_cut(&existing, 5.0, 15.0, 100.0),
            Ok((cut(5.0, 20.0), vec![0]))
        );
        // Начало внутри серой зоны, конец за ней: зона дополняется новым пространством.
        assert_eq!(
            merge_new_cut(&existing, 15.0, 25.0, 100.0),
            Ok((cut(10.0, 25.0), vec![0]))
        );
        // Второе нажатие за серой зоной: всё пространство до неё становится серым.
        assert_eq!(
            merge_new_cut(&existing, 2.0, 12.0, 100.0),
            Ok((cut(2.0, 20.0), vec![0]))
        );
        // Интервал охватывает разрыв и обе серые зоны — они сливаются в одну.
        assert_eq!(
            merge_new_cut(&existing, 5.0, 35.0, 100.0),
            Ok((cut(5.0, 40.0), vec![0, 1]))
        );
        // Касание границ тоже сливает серые участки в один.
        assert_eq!(
            merge_new_cut(&existing, 5.0, 10.0, 100.0),
            Ok((cut(5.0, 20.0), vec![0]))
        );
        assert_eq!(
            merge_new_cut(&existing, 20.0, 30.0, 100.0),
            Ok((cut(10.0, 40.0), vec![0, 1]))
        );
        // Полностью серый участок повторно не вырезается.
        assert_eq!(
            merge_new_cut(&existing, 12.0, 18.0, 100.0),
            Err(NewCutError::AlreadyCut)
        );
        // Свободные интервалы в разрыве и вне серых зон добавляются как есть.
        assert_eq!(
            merge_new_cut(&existing, 22.0, 28.0, 100.0),
            Ok((cut(22.0, 28.0), vec![]))
        );
        assert_eq!(
            merge_new_cut(&existing, 28.0, 22.0, 100.0),
            Ok((cut(22.0, 28.0), vec![]))
        );
        assert_eq!(
            merge_new_cut(&existing, 45.0, 55.0, 100.0),
            Ok((cut(45.0, 55.0), vec![]))
        );
        assert_eq!(
            merge_new_cut(&existing, 25.0, 33.0, 100.0),
            Ok((cut(25.0, 40.0), vec![1]))
        );
        // Слияние цепочки соприкасающихся участков.
        let touching = [cut(10.0, 20.0), cut(20.0, 30.0)];
        assert_eq!(
            merge_new_cut(&touching, 5.0, 12.0, 100.0),
            Ok((cut(5.0, 30.0), vec![0, 1]))
        );
    }

    #[test]
    fn timeline_zoom_keeps_anchor_and_respects_limits() {
        // Вся шкала (1×) → 2× вокруг центра: левый край видимой части сдвигается.
        let scroll = timeline_zoom_scroll(1.0, 2.0, 0.0, 800.0, 400.0);
        assert!((scroll - 400.0).abs() < 1e-3);
        // Якорь у левого края остаётся у левого края.
        assert!(timeline_zoom_scroll(1.0, 4.0, 0.0, 800.0, 0.0).abs() < 1e-3);
        // Якорь у правого края: прокрутка не выходит за конец шкалы.
        let end = timeline_zoom_scroll(1.0, 4.0, 0.0, 800.0, 800.0);
        assert!((end - 2400.0).abs() < 1e-3);
        // Возврат к 1×: прокрутка обнуляется.
        assert!(timeline_zoom_scroll(4.0, 1.0, 1200.0, 800.0, 400.0).abs() < 1e-3);
        // Точка под якорем остаётся на месте и при дробном масштабе.
        let scroll = timeline_zoom_scroll(2.0, 3.0, 500.0, 800.0, 300.0);
        let before = (500.0 + 300.0) / (800.0 * 2.0);
        let after = (scroll + 300.0) / (800.0 * 3.0);
        assert!((before - after).abs() < 1e-4);

        // Предел: на видимой части остаётся не меньше 4 секунд, но не больше 64×.
        assert_eq!(timeline_max_zoom(2.0), 1.0);
        assert_eq!(timeline_max_zoom(16.0), 4.0);
        assert_eq!(timeline_max_zoom(1800.0), 64.0);
        // Шаги «+» и «−» удваивают и уполовинивают масштаб в пределах 1…max.
        assert_eq!(timeline_zoom_step(1.0, 16.0, true), 2.0);
        assert_eq!(timeline_zoom_step(8.0, 10.0, true), 10.0);
        assert_eq!(timeline_zoom_step(10.0, 10.0, true), 10.0);
        assert_eq!(timeline_zoom_step(2.0, 16.0, false), 1.0);
        assert_eq!(timeline_zoom_step(1.0, 16.0, false), 1.0);
        assert_eq!(format_zoom(4.0), "×4");
        assert_eq!(format_zoom(2.5), "×2.5");
    }

    #[test]
    fn timeline_maps_source_time_and_speed_to_dots_and_marks() {
        // Шкала показывает весь исходник, ускоренный в speed раз.
        assert!((timeline_duration(60.0, 1.5) - 40.0).abs() < 1e-6);
        assert!((timeline_duration(60.0, 1.0) - 60.0).abs() < 1e-6);
        // Точка на середине исходника остаётся посередине шкалы.
        let middle = timeline_time_to_x(30.0, 60.0, 10.0, 210.0);
        assert!((middle - 110.0).abs() < 1e-6);
        let end = timeline_time_to_x(60.0, 60.0, 10.0, 210.0);
        assert!((end - 210.0).abs() < 1e-6);
        // Перевод X обратно во время исходника.
        assert!((timeline_x_to_time(110.0, 60.0, 10.0, 210.0) - 30.0).abs() < 1e-6);
        assert!((timeline_x_to_time(5.0, 60.0, 10.0, 210.0) - 0.0).abs() < 1e-6);
        assert!((timeline_x_to_time(300.0, 60.0, 10.0, 210.0) - 60.0).abs() < 1e-6);
        // Шаг засечек подбирается так, чтобы их было немного.
        assert_eq!(timeline_tick_step(40.0), 10.0);
        assert_eq!(timeline_tick_step(8.0), 2.0);
        assert_eq!(timeline_tick_step(600.0), 120.0);
    }

    #[test]
    fn queue_job_copies_cuts_from_video_settings() {
        let mut item = QueueItem::default();
        item.path = "video.mp4".to_owned();
        item.settings.cuts = vec![CutRange {
            start: 5.0,
            end: 15.0,
        }];
        let job = queue_job(&item, &[]);
        assert_eq!(job.cuts, item.settings.cuts);
    }
}
