//! Every word the app shows, in Turkish and English.

use std::sync::atomic::{AtomicU8, Ordering};

use berber_core::framing::Layout;
use berber_core::learn::Lesson;
use berber_core::settings::{
    Group, Key, Kind, Language, Llm, LlmEffort, LlmModel, Profile, WhisperModel,
};
use berber_core::store::{RejectReason, ShortStatus};
use berber_core::{ErrorKind, Message};

use crate::format::{clock, seconds};

static LANG: AtomicU8 = AtomicU8::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Tr,
    En,
}

pub fn set_language(language: Language) {
    let value = match language {
        Language::Turkish => 0,
        Language::English => 1,
    };
    LANG.store(value, Ordering::Relaxed);
}

pub fn lang() -> Lang {
    match LANG.load(Ordering::Relaxed) {
        0 => Lang::Tr,
        _ => Lang::En,
    }
}

fn pick<T>(tr: T, en: T) -> T {
    match lang() {
        Lang::Tr => tr,
        Lang::En => en,
    }
}

macro_rules! keys {
    ($($name:ident => $tr:literal, $en:literal;)+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum K {
            $($name),+
        }

        impl K {
            #[cfg(test)]
            const ALL: &[K] = &[$(K::$name),+];

            fn words(self) -> (&'static str, &'static str) {
                match self {
                    $(K::$name => ($tr, $en)),+
                }
            }
        }
    };
}

keys! {
    AppTitle => "Berber", "Berber";
    WindowMinimize => "Simge durumuna küçült", "Minimize";
    WindowMaximize => "Ekranı kapla", "Maximize";
    WindowRestore => "Önceki boyuta getir", "Restore";
    WindowClose => "Kapat", "Close";
    NavStreams => "Yayınlar", "Streams";
    NavReview => "İnceleme", "Review";
    NavApproved => "Onaylananlar", "Approved";
    NavBrand => "Marka kiti", "Brand kit";
    NavSettings => "Ayarlar", "Settings";
    ComingSoon => "Yakında", "Coming soon";
    ComingSoonBody => "Bu ekran henüz hazır değil.", "This screen is not ready yet.";

    AddPlaceholder => "Twitch yayın linkini ya da video dosyasının yolunu yapıştır",
        "Paste a Twitch VOD link or the path to a video file";
    Add => "Ekle", "Add";
    DropHint => "ya da bir video dosyasını (OBS kaydı, mp4, mkv) buraya sürükle",
        "or drag a video file (OBS recording, mp4, mkv) here";
    ChooseFile => "Dosya seç", "Choose a file";
    ChooseFilePrompt => "Video dosyası seç", "Choose a video file";
    ColStream => "Yayın", "Stream";
    ColSource => "Kaynak", "Source";
    ColLength => "Süre", "Length";
    ColStatus => "Durum", "Status";
    SourceFile => "Dosya", "File";
    LocalFile => "yerel dosya", "local file";
    StatusQueued => "Sırada", "Queued";
    StatusInReview => "İncelemede", "In review";
    StatusDone => "Bitti", "Done";
    StatusFailed => "Hata", "Failed";
    StatusWaiting => "Bekliyor", "Waiting";
    Retry => "Tekrar dene", "Try again";
    Start => "Başlat", "Start";
    NoStreams => "Henüz yayın yok. Bir Twitch linki yapıştır ya da bir video dosyası sürükle.",
        "No streams yet. Paste a Twitch link or drag a video file here.";
    WorkerDown => "Arka plan işleyicisi başlamadı; yayınlar işlenmeyecek.",
        "The background worker did not start; streams will not be processed.";

    Shorts => "Shorts", "Shorts";
    FilterAll => "Tümü", "All";
    FilterPending => "Bekleyen", "Pending";
    FilterApproved => "Onaylı", "Approved";
    FilterRejected => "Reddedilen", "Rejected";
    NoShortsHere => "Bu filtrede short yok.", "No shorts in this filter.";
    NothingToReview => "İncelenecek yayın yok", "Nothing to review";
    NothingToReviewBody => "Bir yayın işlendiğinde shortları burada görürsün.",
        "Once a stream is processed, its shorts show up here.";
    AllDecided => "Bu yayında karar bekleyen short kalmadı.", "Every short of this stream is decided.";
    Back5 => "−5 sn", "−5 s";
    Forward5 => "+5 sn", "+5 s";
    Title => "Başlık", "Title";
    Description => "Açıklama", "Description";
    Layout => "Yerleşim", "Layout";
    WhyPicked => "Neden seçildi", "Why it was picked";
    ChatAnswered => "Cevapladığı mesaj", "The message it answers";
    Reject => "Reddet", "Reject";
    Approve => "Onayla", "Approve";
    Undo => "Kararı geri al", "Undo the decision";
    RejectWhy => "Neden reddediyorsun?", "Why are you rejecting it?";
    RejectExplain => "Berber bunu bu kanalın profiline yazar; sonraki yayınlarda seçimleri buna göre yapar.",
        "Berber notes this for the channel and picks the next streams' shorts with it in mind.";
    RejectNote => "Kendi notun (isteğe bağlı)", "Your own note (optional)";
    RejectPlain => "Nedensiz reddet", "Reject without a reason";
    Cancel => "Vazgeç", "Cancel";
    PreviewSource => "Henüz render edilmedi: kaynak videodan önizleme",
        "Not rendered yet: previewing the source video";
    PlayerFailed => "Video açılamadı", "Could not open the video";
    ShortcutHint => "J / K önceki · sonraki   ·   Space oynat   ·   M ses   ·   E düzenle   ·   A onayla   ·   X reddet",
        "J / K previous · next   ·   Space play   ·   M mute   ·   E edit   ·   A approve   ·   X reject";
    RejectHint => "1–6 neden seç   ·   Enter reddet   ·   Esc vazgeç",
        "1–6 pick a reason   ·   Enter reject   ·   Esc cancel";
    ClaudeCode => "Claude Code", "Claude Code";
    ApiKey => "API anahtarı", "API key";

    NavProcessing => "İşleniyor", "Processing";
    Elapsed => "Geçen süre", "Elapsed";
    StageWaiting => "bekliyor", "waiting";
    StageDone => "bitti", "done";
    StageFailed => "hata", "failed";
    StageStopped => "durduruldu", "stopped";
    Stop => "Durdur", "Stop";
    Resume => "Devam et", "Continue";
    StatusStopped => "Durduruldu", "Stopped";
    Ready => "Hazır olanlar", "Ready";
    ShortsAppearHere => "Shortlar kesildikçe burada görünür.", "Shorts show up here as they are cut.";
    NoShortsMade => "Bu yayından yeterince yüksek puan alan short çıkmadı.",
        "No short from this stream scored high enough.";
    NextRendering => "Sıradaki render ediliyor…", "Rendering the next one…";
    NotRenderedYet => "render bekliyor", "not rendered yet";
    StartReview => "İncelemeye başla", "Start reviewing";
    StartReviewHint => "İşlem bitmesini beklemeden hazır olanlara karar verebilirsin.",
        "You can decide on the ready ones without waiting for the rest.";
    GoToReview => "İncelemeye geç", "Go to review";
    GoToReviewHint => "Bütün shortlar hazır.", "Every short is ready.";
    WorkerOff => "Arka plan işleyicisi çalışmıyor.", "The background worker is not running.";

    NavSetup => "Kurulum", "Setup";
    SetupAgain => "Kurulumu yeniden aç", "Open setup again";
    SetupTagline => "Yayınının berberi. Uzun yayını alır, en iyi anlarını dikey shorts olarak keser.",
        "Your stream's barber. Takes the long VOD and trims its best moments into vertical shorts.";
    SetupLocal => "Her şey bu bilgisayarda çalışır. Dışarı çıkan tek şey, yapay zekâya giden metin.",
        "Everything runs on this computer. The only thing that leaves it is the text sent to the AI.";
    StepLanguage => "Dil", "Language";
    StepProfile => "Kanal tipi", "Channel type";
    StepSpeech => "Konuşma tanıma", "Speech recognition";
    StepAi => "Yapay zekâ", "AI";
    StepReady => "Hazır", "Ready";
    LanguageDesc => "Bu yalnızca arayüzün dili. Yayının dili otomatik algılanır, altyazılar konuşulan dilde çıkar.",
        "This is only the app's language. Your stream's language is detected automatically, and captions come out in the spoken language.";
    ProfileTitle => "Ne tür yayın yapıyorsun?", "What do you stream?";
    ProfileDesc => "Berber \"iyi an\"ı buna göre arar. İstediğin zaman değiştirebilirsin.",
        "Berber looks for a \"good moment\" based on this. You can change it any time.";
    SpeechTitle => "Konuşma tanıma modeli", "Speech recognition model";
    SpeechDesc => "Whisper bir kez indirilir, sonra internetsiz çalışır. İndirme arka planda sürer; sen devam edebilirsin.",
        "Whisper downloads once, then works offline. It downloads in the background; you can keep going.";
    Installed => "✓ İndirildi", "✓ Downloaded";
    AiTitle => "Yapay zekâ bağlantısı", "Connect the AI";
    AiDesc => "Anları seçmek, başlık ve açıklama yazmak için Claude kullanılır. Videon bilgisayarından çıkmaz; yalnızca transkript gider.",
        "Claude picks the moments and writes titles and descriptions. Your video never leaves your computer; only the transcript is sent.";
    Subscription => "Claude aboneliğim", "My Claude subscription";
    Experimental => "deneysel", "experimental";
    SubscriptionDesc => "Bu bilgisayardaki Claude Code ile çalışır. Ek ücret yok, aboneliğinin limitleri geçerli.",
        "Uses Claude Code on this computer. No extra cost; your subscription's limits apply.";
    ClaudeFound => "✓ Claude Code bulundu", "✓ Claude Code found";
    ClaudeMissing => "Claude Code bulunamadı", "Claude Code was not found";
    ClaudeInstallHint => "claude.com/claude-code adresinden kur, sonra terminalde `claude` yazıp giriş yap.",
        "Install it from claude.com/claude-code, then run `claude` in a terminal and log in.";
    KeyTitle => "Claude API anahtarı", "Claude API key";
    KeyDesc => "Kullandığın kadar ödersin. Anahtar sistemin parola kasasında saklanır.",
        "Pay for what you use. The key is kept in your system keychain.";
    KeyTest => "Dene", "Test";
    KeyChecking => "Anahtar deneniyor…", "Checking the key…";
    KeySaved => "✓ Anahtar kaydedildi ve çalışıyor.", "✓ The key is saved and works.";
    KeySavedUnchecked => "Anahtar kaydedildi ama denenemedi:", "The key is saved but could not be checked:";
    KeyNotSaved => "Anahtar kaydedilmedi:", "The key was not saved:";
    KeyStored => "✓ Kayıtlı bir anahtar var; yenisini girersen onun yerine geçer.",
        "✓ A key is already saved; a new one replaces it.";
    KeyFromEnv => "✓ Anahtar ANTHROPIC_API_KEY ortam değişkeninden okunuyor.",
        "✓ The key is read from the ANTHROPIC_API_KEY environment variable.";
    ClaudeModel => "Claude modeli", "Claude model";
    ReadyTitle => "Hazırsın", "You're ready";
    ReadyDesc => "İlk yayınını ekle, gerisini Berber halleder.", "Add your first stream and Berber does the rest.";
    SummarySpeech => "Model", "Model";
    SummaryTools => "Araçlar (ffmpeg, yt-dlp)", "Tools (ffmpeg, yt-dlp)";
    FirstStream => "İlk yayının (isteğe bağlı)", "Your first stream (optional)";
    FirstStreamPlaceholder => "Twitch yayın linki ya da video dosyası", "Twitch VOD link or a video file";
    Back => "Geri", "Back";
    Continue => "Devam", "Continue";
    Begin => "Başla", "Start";
    FetchReady => "hazır", "ready";
    FetchWaiting => "Devam edince indirilir", "downloads once you continue";
    FetchFailed => "indirilemedi", "download failed";
    NoKeyYet => "anahtar yok", "no key yet";
    SubscriptionShort => "Claude aboneliği", "Claude subscription";
    NotFound => "bulunamadı", "not found";

    NavEditor => "Düzenleyici", "Editor";
    EditShort => "Altyazı ve kesimi düzenle", "Edit captions and cut";
    BackToReview => "← İnceleme", "← Review";
    TabCaptions => "Altyazı", "Captions";
    TabFraming => "Kadraj", "Framing";
    SaveAndRender => "Kaydet ve oluştur", "Save and render";
    Captions => "Altyazılar", "Captions";
    CaptionsHint => "Metne tıkla, düzelt. Değişiklik videoya hemen yansır.",
        "Click the text to fix it. Changes show in the video right away.";
    CheckIt => "Kontrol et", "Check";
    CueStart => "Başlangıç", "Start";
    CueEnd => "Bitiş", "End";
    HighlightWord => "Vurgulu kelime", "Highlighted word";
    InTurn => "Sırayla", "In turn";
    AccentForAll => "Vurgu rengi · tüm altyazılar", "Highlight color · all captions";
    PositionForAll => "Konum · tüm altyazılar", "Position · all captions";
    PositionForThis => "Konum · sadece bu altyazı", "Position · this caption only";
    DragHint => "Önizlemedeki altyazıyı sürükleyerek de taşıyabilirsin.",
        "You can also drag the caption in the preview.";
    OnlyThis => "Sadece bu altyazı", "Only this caption";
    OnlyThisHint => "Konum ve boyut yalnızca bunu değiştirir. Kısayol: önizlemede Alt ile sürükle.",
        "Position and size change only this one. Shortcut: Alt-drag in the preview.";
    BackToShared => "Ortak ayara dön", "Back to the shared look";
    OwnTag => "Özel", "Own";
    LayoutFaceScreen => "Yüz + ekran", "Camera + screen";
    LayoutScreen => "Sadece ekran", "Screen only";
    LayoutFace => "Sadece yüz", "Camera only";
    LayoutGame => "Oyun: tam ekran + yuvarlak yüz", "Game: full screen + round camera";
    BoxSize => "Boyut", "Size";
    BoxFace => "Yüz", "Camera";
    BoxScreen => "Ekran", "Screen";
    FramingHint => "Kutuları sürükleyerek taşı, sağ alt köşeden boyutlandır.",
        "Drag the boxes to move them; resize from the bottom-right corner.";
    PreviewDragHint => "Önizlemede yüzü ve ekranı da sürükleyip köşeden boyutlandırabilirsin.",
        "You can also drag and resize the camera and screen in the preview.";
    ResetPlacement => "Yerleşimi sıfırla", "Reset placement";
    CenterAcross => "Yatay ortala", "Center across";
    CenterDown => "Dikey ortala", "Center up/down";
    Detected => "Otomatik tespit", "Detected";
    FindAgain => "Tekrar bul", "Detect again";
    NothingDetected => "Bu short'un kendi tespiti yok; yayının ayarı kullanılıyor.",
        "This short has no detection of its own; the stream's is used.";
    ApplyToStream => "Bu kutuları yayının tüm short'larına uygula",
        "Use these boxes in every short of this stream";
    UndoApply => "Geri al", "Undo";
    NotForScene => "Bu sahne için önerilmez; yine de kullanılabilir.",
        "Not suggested for this scene; you can still use it.";
    SplitHere => "Burada böl", "Split here";
    DeleteSection => "Bölümü sil", "Delete section";
    TrackFraming => "Kadraj", "Framing";
    FramingKeys => "S böl · Del bölümü sil · Ctrl+Z geri al · ◆ önerilen kesim",
        "S split · Del delete section · Ctrl+Z undo · ◆ suggested cut";
    PositionTop => "Üst", "Top";
    PositionMiddle => "Orta", "Middle";
    PositionBottom => "Alt", "Bottom";
    SizeForAll => "Boyut · tüm altyazılar", "Size · all captions";
    SizeForThis => "Boyut · sadece bu altyazı", "Size · this caption only";
    SizeSmall => "Küçük", "Small";
    SizeMedium => "Orta", "Medium";
    SizeLarge => "Büyük", "Large";
    Split => "Böl", "Split";
    DeleteCue => "Sil", "Delete";
    CutSilences => "Sessizlikleri kes", "Cut silences";
    TrackVideo => "Video", "Video";
    TrackCaptions => "Altyazı", "Captions";
    TrackChat => "Chat", "Chat";
    TrackAudio => "Ses", "Audio";
    Saved => "Kaydedildi", "Saved";
    Saving => "Kaydedilecek…", "Saving…";
    SaveFailed => "Kaydedilemedi:", "Could not save:";
    RenderDone => "Video yeniden oluşturuldu.", "The video is made again.";
    RenderFailed => "Oluşturulamadı:", "Could not render:";
    NoEditFile => "Bu shortun düzenleme dosyası henüz yok. Short render edildikten sonra düzenleyebilirsin.",
        "This short has no edit file yet. You can edit it once it is rendered.";
    NoCaptions => "Bu shortta altyazı yok.", "This short has no captions.";
    PickCaption => "Düzenlemek için bir altyazı seç.", "Pick a caption to edit it.";
    EditorHint => "Space oynat   ·   S böl   ·   Del sil   ·   Ctrl+Z geri al   ·   Ctrl+Shift+Z yinele",
        "Space play   ·   S split   ·   Del delete   ·   Ctrl+Z undo   ·   Ctrl+Shift+Z redo";

    ChangeFolder => "Klasörü değiştir", "Change folder";
    Change => "Değiştir", "Change";
    FolderPickerFailed => "Klasör seçme penceresi açılamadı", "Could not open the folder picker";
    OpenFolder => "Klasörü aç", "Open folder";
    ChooseFolderPrompt => "Shortların çıkarılacağı klasörü seç", "Choose where shorts are exported";
    ExportFolder => "Klasör:", "Folder:";
    DefaultFolder => "(varsayılan)", "(default)";
    ExportFailed => "Çıkarılamadı:", "Could not export:";
    Copying => "Klasöre kopyalanıyor…", "Copying to the folder…";
    NeedsRender => "Düzenlendi; çıkarırken yeniden render edilir", "Edited; rendered again on export";
    RenderReady => "Render hazır", "Rendered";
    AllStreams => "Tüm yayınlar", "All streams";
    NotPosted => "Paylaşılmamış", "Not posted";
    Posted => "Paylaşılan", "Posted";
    PostedAll => "Hepsi", "All";
    PostedOn => "Paylaştım", "Posted on";
    OtherPlatform => "Başka", "Other";
    CopyTitle => "Başlığı kopyala", "Copy title";
    CopyDescription => "Açıklamayı kopyala", "Copy description";
    CopyAll => "Hepsini kopyala", "Copy all";
    Copied => "Kopyalandı", "Copied";
    NoDescription => "Boş", "Empty";
    Unapprove => "Onaydan çıkar", "Unapprove";
    Unapproved => "Onaydan çıkarıldı; incelemede yeniden bekliyor.",
        "Unapproved; it waits in review again.";
    NothingApproved => "Henüz onaylanan short yok", "No approved shorts yet";
    NothingApprovedBody => "İncelemede onayladığın shortlar burada, dışa aktarılmaya hazır bekler.",
        "Shorts you approve in review wait here, ready to export.";

    BrandIntro => "Bir kez ayarla, bütün short'larına uygulansın. Editörde tek tek değiştirebilirsin.",
        "Set it once and every short gets it. You can still change each one in the editor.";
    BrandCaptions => "Altyazı", "Captions";
    BrandUppercase => "BÜYÜK HARF", "UPPERCASE";
    BrandAccent => "Vurgu rengi", "Highlight color";
    BrandAccentInvalid => "Renk #RRGGBB biçiminde olmalı, örneğin #FFE500.",
        "The color must look like #RRGGBB, for example #FFE500.";
    BrandLogo => "Logo", "Logo";
    BrandLogoDrop => "Logonu buraya sürükle · PNG", "Drag your logo here · PNG";
    BrandLogoChoose => "Dosya seç", "Choose a file";
    BrandLogoChange => "Değiştir", "Change";
    BrandLogoRemove => "Kaldır", "Remove";
    BrandLogoPrompt => "Logo seç (PNG)", "Choose a logo (PNG)";
    BrandLogoNotPng => "Logo bir PNG dosyası olmalı.", "The logo must be a PNG file.";
    BrandLogoMissing => "Logo dosyası artık orada değil; render'da logo olmaz.",
        "The logo file is no longer there; renders will have no logo.";
    BrandLogoPickerFailed => "Dosya seçici açılamadı", "The file picker did not open";
    BrandLogoOneFile => "Tek bir PNG dosyası bırak.", "Drop a single PNG file.";
    BrandCorner => "Köşe", "Corner";
    CornerTopLeft => "Sol üst", "Top left";
    CornerTopRight => "Sağ üst", "Top right";
    CornerBottomLeft => "Sol alt", "Bottom left";
    CornerBottomRight => "Sağ alt", "Bottom right";
    BrandBubble => "Chat balonu", "Chat bubble";
    BrandBubbleBody => "Short bir chat sorusuna cevapsa soru videonun üstünde görünür.",
        "When a short answers a chat question, the question shows over the video.";
    BubbleTwitch => "Twitch", "Twitch";
    BubbleKick => "Kick", "Kick";
    BubblePlain => "Sade", "Plain";
    BrandEndCard => "Kapanış ekranı", "End card";
    BrandEndCardText => "Kartta yazacak", "Text on the card";
    BrandEndCardDefault => "Takip etmeyi unutma", "Follow for more";
    BrandEndCardLength => "Süre", "Length";
    BrandPreviewShort => "Short", "Short";
    BrandPreviewEnd => "Kapanış", "End card";
    BrandEndCardOff => "Kapanış kartı kapalı", "End card off";
    BrandSampleNone => "Henüz short yok; örnek bir kare gösteriliyor.",
        "No shorts yet; showing a sample frame.";
    BrandSampleCaption => "bunu canlı yayında deneyelim", "let's try this live on stream";
    BrandSampleChat => "bu nasıl çalışıyor?", "how does this work?";
    BrandApply => "Mevcut short'lara uygula", "Apply to existing shorts";
    BrandApplyBody => "Kesim, altyazı metni ve yerleşim olduğu gibi kalır; yalnızca yazı tipi, harf, vurgu rengi, logo, chat balonu ve kapanış kartı değişir. Render kendiliğinden başlamaz.",
        "The cut, caption text and layout stay as they are; only the font, case, highlight color, logo, chat bubble and end card change. Nothing renders on its own.";
    BrandApplyPending => "Bekleyenler", "Pending";
    BrandApplyApproved => "Bekleyenler ve onaylananlar", "Pending and approved";
    BrandApplyUpToDate => "Seçilen short'ların hepsi güncel.", "Every chosen short is up to date.";
    BrandApplyCounting => "Short'lar taranıyor…", "Looking through the shorts…";
    BrandUndo => "Geri al", "Undo";
    BrandUndone => "Geri alındı; short'lar eski hâline döndü.",
        "Undone; the shorts are back as they were.";

    SettingsIntro => "Her değişiklik hemen kaydedilir ve sıradaki yayından itibaren geçerli olur.",
        "Every change is saved right away and applies from the next stream on.";
    SettingOn => "Açık", "On";
    SettingOff => "Kapalı", "Off";
    UseDefault => "Varsayılana dön", "Use the default";
    Download => "İndir", "Download";
    LookAgain => "Tekrar bak", "Look again";
    KeySaveAndTest => "Kaydet ve dene", "Save and test";
    KeyRemove => "Anahtarı kaldır", "Remove the key";
    KeyRemoved => "Anahtar parola kasasından kaldırıldı.", "The key was removed from the keychain.";
    KeyNotRemoved => "Anahtar kaldırılamadı:", "The key was not removed:";
    KeyNewPlaceholder => "Yeni anahtar: sk-ant-…", "New key: sk-ant-…";
    VocabularyPlaceholder => "Kelime ekle ve Enter'a bas; virgülle birden fazla",
        "Add a word and press Enter; several with commas";
    VocabularyEmpty => "Henüz kelime yok.", "No words yet.";
    RemoveWord => "Kaldır", "Remove";
    SettingsBrandBody => "Bu ayarlar canlı önizlemeyle Marka kiti ekranında:",
        "These live on the Brand kit screen, with a live preview:";
    OpenBrand => "Marka kitini aç", "Open the brand kit";
    SettingsSetupBody => "Dil, kanal tipi, model ve yapay zekâ adımlarını baştan geç.",
        "Walk through language, channel type, model and AI again.";

    Delete => "Sil", "Delete";
    Deleting => "Siliniyor…", "Deleting…";
    StoppingAndDeleting => "Durduruluyor ve siliniyor…", "Stopping and deleting…";
    Measuring => "Hesaplanıyor…", "Measuring…";
    DeleteNoUndo => "Bu geri alınamaz.", "This cannot be undone.";
    DeleteGoes => "Silinecekler", "What goes";
    DeleteStays => "Kalanlar", "What stays";
    ModelDeleteBusy => "İndirme ya da yazıya dökme sürerken silinemez.",
        "Cannot be deleted while a model downloads or a transcription runs.";
    ModelDeleteCurrent => "Bu, seçili model. Yeniden indirilene kadar yeni yayınlar yazıya dökme aşamasında durur; buradan İndir'e basman yeterli.",
        "This is the selected model. Until it is downloaded again, new streams stop at the transcript stage; press Download here to get it back.";
    StreamActions => "Sil ya da yer aç", "Delete or free up space";
    DeleteTranscript => "Transkript ve Berber'in bu yayın için tuttuğu diğer dosyalar",
        "The transcript and the other files Berber keeps for this stream";
    DeleteStopsFirst => "Bu yayın şu an işleniyor; silinmeden önce durdurulur.",
        "This stream is being processed; it is stopped before it is deleted.";
    DeleteStream => "Yayını sil", "Delete the stream";
    FreeUpNote => "Yalnızca videoyu silersen short'lar ve transkript kalır; render edilmemiş bir short'u önizlemek ya da düzenlemek için videoyu yeniden indirirsin.",
        "If you only delete the video, the shorts and transcript stay; to preview or edit a short that is not rendered, you download the video again.";
    VideoGone => "video silindi", "video deleted";
    SourceGone => "Kaynak video yer açmak için silindi.", "The source video was deleted to free up space.";
    SourceGoneBody => "Bu short'u önizlemek ya da düzenlemek için videoyu yeniden indir; short'lar ve kararların yerinde kalır.",
        "Download it again to preview or edit this short; the shorts and your decisions stay as they are.";
    DownloadAgain => "Videoyu yeniden indir", "Download the video again";
    DeleteShort => "Short'u sil", "Delete the short";
    DeleteShortKey => "Kısayol: Delete", "Shortcut: Delete";
    DeleteShortBody => "Render edilen videosu, küçük resmi, düzenlemeleri ve kaydı silinir.",
        "Its rendered video, thumbnail, edits and entry are deleted.";
    DeleteShortBusy => "Yayın işlenirken short'ları silinemez.",
        "A stream's shorts cannot be deleted while it is being processed.";
}

pub fn t(key: K) -> &'static str {
    let (tr, en) = key.words();
    pick(tr, en)
}

pub fn profile(profile: Profile) -> &'static str {
    match profile {
        Profile::Software => pick("Yazılım", "Software"),
        Profile::JustChatting => pick("Sohbet", "Just chatting"),
        Profile::Gaming => pick("Oyun", "Gaming"),
        Profile::Mixed => pick("Karışık", "Mixed"),
    }
}

pub fn llm(llm: Llm) -> &'static str {
    match llm {
        Llm::ClaudeCode => t(K::ClaudeCode),
        Llm::ApiKey => t(K::ApiKey),
    }
}

pub fn group(group: Group) -> &'static str {
    match group {
        Group::General => pick("Genel", "General"),
        Group::Speech => t(K::StepSpeech),
        Group::Claude => t(K::StepAi),
        Group::Shorts => t(K::Shorts),
        Group::BrandKit => t(K::NavBrand),
    }
}

pub fn setting(key: Key) -> (&'static str, &'static str) {
    match key {
        Key::Language => pick(
            ("Dil", "Arayüzün ve yazılan başlıkların dili."),
            (
                "Language",
                "The language of the app and of the titles it writes.",
            ),
        ),
        Key::Profile => pick(
            ("Kanal tipi", "Berber iyi anı buna göre arar."),
            (
                "Channel type",
                "Decides what Berber counts as a good moment.",
            ),
        ),
        Key::WhisperModel => pick(
            (
                "Model",
                "Daha hızlı ya da daha doğru. Bir kez indirilir, sonra internetsiz çalışır.",
            ),
            (
                "Model",
                "Faster or more accurate. Downloads once, then works offline.",
            ),
        ),
        Key::Llm => pick(
            ("Bağlantı", "Berber'in Claude'a nasıl ulaşacağı."),
            ("Connection", "How Berber reaches Claude."),
        ),
        Key::LlmModel => pick(
            ("Model", "Shortları kesen ve başlıklarını yazan model."),
            (
                "Model",
                "The model that cuts shorts and writes their titles.",
            ),
        ),
        Key::LlmFindModel => pick(
            (
                "Tarama modeli",
                "Bütün yayını okuyup anları arayan, daha ucuz model.",
            ),
            (
                "Scanning model",
                "The cheaper model that reads the whole stream for moments.",
            ),
        ),
        Key::LlmEffort => pick(
            (
                "Düşünme seviyesi",
                "Claude'un ne kadar düşüneceği; Otomatik'te her adım kendisi seçer.",
            ),
            (
                "Effort",
                "How hard Claude thinks; with Auto each step chooses.",
            ),
        ),
        Key::MinScore => pick(
            (
                "En düşük puan",
                "Bir shortun tutulması için 10 üzerinden alması gereken puan. Boş bırakırsan kanal tipininki geçerli.",
            ),
            (
                "Minimum score",
                "The score out of 10 a short needs to be kept. Leave it empty to use the channel type's.",
            ),
        ),
        Key::Censor => pick(
            (
                "Küfürleri gizle",
                "Başlık, açıklama, chat mesajı ve altyazılarda.",
            ),
            (
                "Mask swear words",
                "In titles, descriptions, chat messages and captions.",
            ),
        ),
        Key::Vocabulary => pick(
            (
                "Sözlük",
                "İsimler, projeler, iç şakalar; konuşma tanıma bunları doğru yazsın.",
            ),
            (
                "Vocabulary",
                "Names, projects and in-jokes, so speech recognition spells them right.",
            ),
        ),
        Key::OutputDir => pick(
            ("Çıktı klasörü", "Dışa aktarılan shortların gittiği yer."),
            ("Output folder", "Where exported shorts go."),
        ),
        Key::CaptionFont => pick(("Yazı tipi", ""), ("Font", "")),
        Key::CaptionUppercase => pick(("Büyük harf", ""), ("Uppercase", "")),
        Key::CaptionAccent => (t(K::BrandAccent), ""),
        Key::Logo => (t(K::BrandLogo), ""),
        Key::LogoCorner => pick(("Logo köşesi", ""), ("Logo corner", "")),
        Key::EndCard => (t(K::BrandEndCard), ""),
        Key::EndCardSeconds => pick(("Kapanış süresi", ""), ("End card length", "")),
        Key::BubbleStyle => (t(K::BrandBubble), ""),
        Key::Learn => pick(
            (
                "Kararlarından öğren",
                "Onayladığın ve reddettiğin shortlardan sonrakileri nasıl keseceğini öğrenir.",
            ),
            (
                "Learn from your decisions",
                "Learns from approved and rejected shorts how to cut the next ones.",
            ),
        ),
        Key::LearnFromNotes => pick(
            (
                "Ret notlarını Claude'a ilet",
                "120 karaktere kadar notlar Claude'a kelimesi kelimesine gider.",
            ),
            (
                "Pass rejection notes to Claude",
                "Notes of up to 120 characters go to Claude word for word.",
            ),
        ),
    }
}

pub fn effort(effort: LlmEffort) -> &'static str {
    match effort {
        LlmEffort::Auto => pick("Otomatik", "Auto"),
        LlmEffort::Low => pick("Düşük", "Low"),
        LlmEffort::Medium => pick("Orta", "Medium"),
        LlmEffort::High => pick("Yüksek", "High"),
        LlmEffort::XHigh => pick("Çok yüksek", "Very high"),
        LlmEffort::Max => pick("En yüksek", "Highest"),
    }
}

pub fn choice(key: Key, value: &'static str) -> &'static str {
    let named = match key {
        Key::Language => Language::parse(value).map(language),
        Key::Profile => Profile::parse(value).map(profile),
        Key::WhisperModel => WhisperModel::parse(value).map(whisper_model_name),
        Key::Llm => Llm::parse(value).map(llm),
        Key::LlmModel | Key::LlmFindModel => LlmModel::parse(value).map(llm_model),
        Key::LlmEffort => LlmEffort::parse(value).map(effort),
        _ => None,
    };
    named.unwrap_or(value)
}

/// Why a value typed for a setting of this kind was not taken.
pub fn invalid(kind: Kind) -> String {
    match kind {
        Kind::Integer { min, max } => pick(
            format!("{min} ile {max} arasında bir tam sayı gir."),
            format!("Enter a whole number from {min} to {max}."),
        ),
        Kind::Seconds { min, max } => pick(
            format!("{min} ile {max} saniye arasında bir süre gir."),
            format!("Enter a length from {min} to {max} seconds."),
        ),
        Kind::Color => t(K::BrandAccentInvalid).into(),
        Kind::Png => t(K::BrandLogoNotPng).into(),
        _ => error(ErrorKind::InvalidSetting).into(),
    }
}

pub fn profile_default(score: u8) -> String {
    pick(
        format!("Kanal tipinin eşiği: {score}"),
        format!("The channel type's: {score}"),
    )
}

pub fn profile_line(p: Profile) -> String {
    pick(
        format!("Profil: {}", profile(p)),
        format!("Profile: {}", profile(p)),
    )
}

pub fn llm_line(l: Llm) -> String {
    format!("LLM: {}", llm(l))
}

pub fn stage_note(stage: &str) -> &'static str {
    match stage {
        "metadata" => pick(
            "Yayının başlığı, kanalı ve süresi okunur",
            "Reads the stream's title, channel and length",
        ),
        "video" => pick(
            "Video bu bilgisayara indirilir",
            "Downloads the video to this computer",
        ),
        "chat" => pick("Chat geçmişi alınır", "Fetches the chat replay"),
        "audio" => pick(
            "Konuşma sesi videodan ayrılır",
            "Pulls the speech out of the video",
        ),
        "transcript" => pick(
            "Whisper bu bilgisayarda çalışıyor",
            "Whisper runs on this computer",
        ),
        "signals" => pick(
            "Chat patlamaları ve yüksek sesli anlar ölçülür",
            "Measures chat bursts and loud stretches",
        ),
        "moments" => pick(
            "Claude, transkriptteki iyi anları arıyor",
            "Claude looks for good moments in the transcript",
        ),
        "shorts" => pick(
            "Her an için başlangıç ve bitiş ayarlanır, 10 üzerinden puan verilir",
            "Each moment gets a start and an end, and a score out of 10",
        ),
        "framing" => pick(
            "Yüzün ve ekranın yeri bulunur",
            "Finds where the face and the screen are",
        ),
        "layout" => pick(
            "Her short için yerleşim seçilir",
            "Picks a layout for each short",
        ),
        "render" => pick(
            "Dikey video, altyazı ve chat balonu",
            "Vertical video, captions and chat bubble",
        ),
        _ => "",
    }
}

pub fn profile_card(profile: Profile) -> (&'static str, &'static str) {
    match profile {
        Profile::Software => pick(
            (
                "Fikirler, hikâyeler, chat sorularına cevaplar",
                "Örn. \"İlk haftamda prod'u düşürdüm\"",
            ),
            (
                "Ideas, stories, answers to chat questions",
                "e.g. \"I took prod down in my first week\"",
            ),
        ),
        Profile::JustChatting => pick(
            (
                "Hikâyeler, tepkiler, chat ile atışmalar",
                "Örn. bir anının en komik yeri",
            ),
            (
                "Stories, reactions, banter with chat",
                "e.g. the funniest part of a story",
            ),
        ),
        Profile::Gaming => pick(
            (
                "Clutch anlar, fail'ler, komik tepkiler",
                "Ses ve chat patlamalarına da bakar",
            ),
            (
                "Clutches, fails, funny reactions",
                "Also listens for loud moments and chat bursts",
            ),
        ),
        Profile::Mixed => pick(
            ("Hepsinden biraz", "Her yayında en uygun ölçüyü dener"),
            ("A bit of everything", "Finds the right mix for each stream"),
        ),
    }
}

pub fn whisper_model(model: WhisperModel) -> (&'static str, &'static str) {
    match model {
        WhisperModel::Fast => pick(
            ("Hızlı", "Eski ya da ekran kartı olmayan bilgisayarlar için"),
            ("Fast", "For older computers or no graphics card"),
        ),
        WhisperModel::Balanced => pick(
            (
                "Dengeli · önerilen",
                "Çoğu bilgisayar için en iyi hız/kalite dengesi",
            ),
            (
                "Balanced · recommended",
                "The best speed and quality for most computers",
            ),
        ),
        WhisperModel::Best => pick(
            ("En iyi", "En doğru sonuç, daha yavaş"),
            ("Best", "Most accurate, slower"),
        ),
    }
}

pub fn whisper_model_name(model: WhisperModel) -> &'static str {
    let name = whisper_model(model).0;
    name.split(" · ").next().unwrap_or(name)
}

pub fn llm_model(model: LlmModel) -> &'static str {
    match model {
        LlmModel::Opus5_5 => "Opus 5.5",
        LlmModel::Sonnet5_5 => "Sonnet 5.5",
        LlmModel::Haiku5_5 => "Haiku 5.5",
    }
}

/// The step 1 heading, in both languages since none is chosen yet.
pub const LANGUAGE_HEADING: (&str, &str) = ("Dilini seç", "Choose your language");

pub fn language_card(language: Language) -> (&'static str, &'static str, &'static str) {
    match language {
        Language::Turkish => ("Türkçe", "Arayüz Türkçe olur.", "✓ Seçildi"),
        Language::English => ("English", "The interface will be in English.", "✓ Selected"),
    }
}

pub const KEY_PLACEHOLDER: &str = "sk-ant-…";

pub fn language(language: Language) -> &'static str {
    language_card(language).0
}

pub fn step_of(step: usize, total: usize) -> String {
    pick(
        format!("Adım {step} / {total}"),
        format!("Step {step} of {total}"),
    )
}

/// `Downloading · 620 MB / 874 MB`
pub fn fetching(done: u64, total: Option<u64>) -> String {
    let bytes = berber_core::paths::human_bytes;
    let text = match total {
        Some(total) => format!("{} / {}", bytes(done), bytes(total)),
        None => bytes(done),
    };
    pick(
        format!("İndiriliyor · {text}"),
        format!("Downloading · {text}"),
    )
}

pub fn time_left(left_s: f64) -> String {
    pick(
        format!("~{} kaldı", seconds(left_s)),
        format!("~{} left", seconds(left_s)),
    )
}

pub fn fetching_short(percent: u32) -> String {
    pick(
        format!("iniyor %{percent}"),
        format!("downloading {percent}%"),
    )
}

pub fn percent(fraction: f64) -> String {
    let percent = (fraction.clamp(0.0, 1.0) * 100.0).floor();
    pick(format!("%{percent:.0}"), format!("{percent:.0}%"))
}

pub fn rendered_of(rendered: usize, total: usize) -> String {
    pick(
        format!("{total} short · {rendered} render edildi"),
        format!("{total} shorts · {rendered} rendered"),
    )
}

pub fn tile_meta(duration: f64, score: Option<f64>) -> String {
    let score = score
        .map(crate::format::score)
        .unwrap_or_else(|| "–".into());
    pick(
        format!("{} · puan {score}", seconds(duration)),
        format!("{} · score {score}", seconds(duration)),
    )
}

pub fn layout(layout: Layout) -> &'static str {
    match layout {
        Layout::FaceScreen => pick("Yüz + ekran", "Face + screen"),
        Layout::Face => pick("Sadece yüz", "Face only"),
        Layout::Screen => pick("Sadece ekran", "Screen only"),
        Layout::Game => pick("Oyun", "Game"),
    }
}

pub fn reason(reason: RejectReason) -> &'static str {
    match reason {
        RejectReason::TooLong => pick("Çok uzun", "Too long"),
        RejectReason::Boring => pick("Konu ilginç değil", "Boring"),
        RejectReason::CutBadly => pick("Başı ya da sonu kesik", "Cut off at the start or end"),
        RejectReason::Personal => pick("Kişisel / özel", "Too personal"),
        RejectReason::BadAv => pick("Ses ya da görüntü kötü", "Bad picture or sound"),
        RejectReason::Other => pick("Başka", "Something else"),
    }
}

pub fn short_status(status: ShortStatus) -> &'static str {
    match status {
        ShortStatus::Pending => pick("karar bekliyor", "awaiting a decision"),
        ShortStatus::Approved => pick("onaylandı", "approved"),
        ShortStatus::Rejected => pick("reddedildi", "rejected"),
    }
}

pub fn status_line(status: &str) -> String {
    pick(format!("Durum: {status}"), format!("Status: {status}"))
}

pub fn stage(stage: &str) -> &'static str {
    match stage {
        "metadata" => pick("Bilgiler", "Details"),
        "video" => pick("İndirme", "Download"),
        "chat" => pick("Chat geçmişi", "Chat replay"),
        "audio" => pick("Ses ayırma", "Audio"),
        "transcript" => pick("Transkript", "Transcript"),
        "signals" => pick("Sinyaller", "Signals"),
        "moments" => pick("Konu bulma", "Finding moments"),
        "shorts" => pick("Kesme ve puanlama", "Cutting and scoring"),
        "framing" => pick("Kadraj", "Framing"),
        "layout" => pick("Yerleşim", "Layout"),
        "render" => pick("Altyazı ve render", "Captions and render"),
        _ => pick("İşleniyor", "Processing"),
    }
}

pub fn streams_summary(streams: usize, shorts: usize, disk: Option<u64>) -> String {
    let mut text = pick(
        format!("{streams} yayın · {shorts} short"),
        format!("{streams} streams · {shorts} shorts"),
    );
    if let Some(bytes) = disk {
        let size = berber_core::paths::human_bytes(bytes);
        text.push_str(&pick(
            format!(" · disk {size}"),
            format!(" · {size} on disk"),
        ));
    }
    text
}

pub fn shorts_decided(total: usize, decided: usize) -> String {
    pick(
        format!("{total} short · {decided} karar verildi"),
        format!("{total} shorts · {decided} decided"),
    )
}

pub fn shorts_done(approved: usize, rejected: usize) -> String {
    if approved + rejected == 0 {
        return pick("short çıkmadı", "no shorts").into();
    }
    pick(
        format!("{approved} short onaylandı · {rejected} reddedildi"),
        format!("{approved} approved · {rejected} rejected"),
    )
}

pub fn decided_of(decided: usize, total: usize) -> String {
    pick(
        format!("{decided} / {total} karar verildi"),
        format!("{decided} of {total} decided"),
    )
}

pub fn short_meta(number: i64, duration: f64, score: Option<f64>) -> String {
    let score = score
        .map(crate::format::score)
        .unwrap_or_else(|| "–".into());
    pick(
        format!("{number:02} · {} · puan {score}", seconds(duration)),
        format!("{number:02} · {} · score {score}", seconds(duration)),
    )
}

pub fn rejected_meta(reason: RejectReason) -> String {
    pick(
        format!("reddedildi · {}", self::reason(reason)),
        format!("rejected · {}", self::reason(reason)),
    )
}

pub fn short_of(index: usize, total: usize) -> String {
    format!("Short {index:02} / {total:02}")
}

pub fn start_at(at: f64) -> String {
    pick(
        format!("Başlangıç {}", clock(at)),
        format!("Start {}", clock(at)),
    )
}

pub fn end_at(at: f64) -> String {
    pick(format!("Bitiş {}", clock(at)), format!("End {}", clock(at)))
}

pub fn source_size(width: u32, height: u32) -> String {
    pick(
        format!("Kaynak {width}×{height}"),
        format!("Source {width}×{height}"),
    )
}

pub fn detected(confidence: f64, found: &str) -> String {
    let share = (confidence * 100.0).round();
    pick(
        format!("{found} bulundu · güven %{share}"),
        format!("{found} found · {share}% sure"),
    )
}

pub fn upscale(factor: f64) -> String {
    pick(
        format!("Kaynak küçük: {factor:.1} kat büyütülecek, bulanık görünebilir."),
        format!("The source is small: it is enlarged {factor:.1}×, and may look blurry."),
    )
}

pub fn applied(count: usize) -> String {
    pick(
        format!("{count} short'a uygulandı"),
        format!("Used in {count} shorts"),
    )
}

pub fn output(layout: &str) -> String {
    pick(
        format!("Çıktı · 1080×1920 · {layout}"),
        format!("Output · 1080×1920 · {layout}"),
    )
}

pub fn clip(number: usize, at: f64) -> String {
    pick(
        format!("Klip {number} · {}", clock(at)),
        format!("Clip {number} · {}", clock(at)),
    )
}

pub fn reset_owns(count: usize) -> String {
    pick(
        format!("Tüm istisnaları sıfırla ({count})"),
        format!("Reset all exceptions ({count})"),
    )
}

pub fn caption_number(number: usize) -> String {
    pick(format!("Altyazı {number}"), format!("Caption {number}"))
}

pub fn editor_meta(position: i64, duration: f64, cues: usize, unsure: usize) -> String {
    let length = crate::format::tenths(duration);
    let check = match (unsure, lang()) {
        (0, Lang::Tr) => "hepsi kontrol edildi".to_string(),
        (0, Lang::En) => "all checked".to_string(),
        (n, Lang::Tr) => format!("{n} kontrol bekliyor"),
        (n, Lang::En) => format!("{n} to check"),
    };
    pick(
        format!("Short {position:02} · {length} · {cues} altyazı · {check}"),
        format!("Short {position:02} · {length} · {cues} captions · {check}"),
    )
}

pub fn showing(from: f64, to: f64) -> String {
    pick(
        format!("{} – {} gösteriliyor", seconds(from), seconds(to)),
        format!("showing {} – {}", seconds(from), seconds(to)),
    )
}

pub fn rendering(fraction: f64) -> String {
    pick(
        format!("Oluşturuluyor %{:.0}", fraction * 100.0),
        format!("Rendering {:.0}%", fraction * 100.0),
    )
}

pub fn posted_of(shared: usize, total: usize) -> String {
    pick(
        format!("{shared} / {total} paylaşıldı"),
        format!("{shared} / {total} posted"),
    )
}

pub fn export_to(dir: &str) -> String {
    pick(format!("{dir} klasörüne çıkar"), format!("Export to {dir}"))
}

pub fn export_all(count: usize) -> String {
    pick(
        format!("Tümünü çıkar ({count})"),
        format!("Export all ({count})"),
    )
}

pub fn exported(count: usize) -> String {
    pick(
        format!("{count} short klasöre çıkarıldı"),
        format!(
            "Exported {count} short{}",
            if count == 1 { "" } else { "s" }
        ),
    )
}

pub fn in_stream(from: f64, to: f64) -> String {
    pick(
        format!("Yayında {} – {}", clock(from), clock(to)),
        format!("In the stream {} – {}", clock(from), clock(to)),
    )
}

pub fn model_delete_title(model: WhisperModel) -> String {
    let name = whisper_model_name(model);
    pick(
        format!("{name} konuşma modeli silinsin mi?"),
        format!("Delete the {name} speech model?"),
    )
}

pub fn model_delete_frees(bytes: u64) -> String {
    let size = berber_core::paths::human_bytes(bytes);
    pick(
        format!("{size} yer açılır. İstediğin zaman yeniden indirebilirsin."),
        format!("Frees {size}. You can download it again any time."),
    )
}

pub fn model_deleted(model: WhisperModel, bytes: u64) -> String {
    let name = whisper_model_name(model);
    let size = berber_core::paths::human_bytes(bytes);
    pick(
        format!("{name} modeli silindi; {size} yer açıldı."),
        format!("Deleted the {name} model; freed {size}."),
    )
}

pub fn delete_stream_title(title: &str) -> String {
    pick(
        format!("“{title}” silinsin mi?"),
        format!("Delete “{title}”?"),
    )
}

pub fn downloaded_video(bytes: u64) -> String {
    let size = berber_core::paths::human_bytes(bytes);
    pick(
        format!("İndirilen video · {size}"),
        format!("The downloaded video · {size}"),
    )
}

pub fn delete_shorts_line(total: usize, approved: usize, exported: usize) -> String {
    pick(
        format!("{total} short ({approved} onaylı, {exported} dışa aktarılmış)"),
        match total {
            1 => format!("1 short ({approved} approved, {exported} exported)"),
            n => format!("{n} shorts ({approved} approved, {exported} exported)"),
        },
    )
}

pub fn delete_frees(bytes: u64) -> String {
    let size = berber_core::paths::human_bytes(bytes);
    pick(
        format!("Toplam {size} yer açılır."),
        format!("Frees {size} in all."),
    )
}

pub fn own_file_stays(path: &str) -> String {
    pick(
        format!("Senin video dosyan ({path}) olduğu yerde kalır."),
        format!("Your video file ({path}) stays where it is."),
    )
}

pub fn exports_stay(dir: &str) -> String {
    pick(
        format!(
            "Dışa aktarılan videolar ve .txt dosyaları ({dir}) asla silinmez; yalnızca Berber'in kendi verileri silinir."
        ),
        format!(
            "Exported videos and .txt files ({dir}) are never deleted; only Berber's own data goes."
        ),
    )
}

pub fn free_up(bytes: u64) -> String {
    let size = berber_core::paths::human_bytes(bytes);
    pick(
        format!("Yalnızca videoyu sil ({size})"),
        format!("Only delete the video ({size})"),
    )
}

pub fn stream_deleted(id: i64, bytes: u64) -> String {
    let size = berber_core::paths::human_bytes(bytes);
    pick(
        format!("#{id} silindi; {size} yer açıldı."),
        format!("Deleted #{id}; freed {size}."),
    )
}

pub fn video_deleted(id: i64, bytes: u64) -> String {
    let size = berber_core::paths::human_bytes(bytes);
    pick(
        format!("#{id} videosu silindi; {size} yer açıldı."),
        format!("Deleted the video of #{id}; freed {size}."),
    )
}

pub fn left_behind(path: &str) -> String {
    pick(
        format!("Bazı dosyalar silinemedi ({path}); bir sonraki silmede yeniden denenir."),
        format!("Some files could not be deleted ({path}); Berber tries again on the next delete."),
    )
}

pub fn delete_short_title(number: i64) -> String {
    pick(
        format!("Short {number} silinsin mi?"),
        format!("Delete short {number}?"),
    )
}

pub fn exported_copy_stays(path: &str) -> String {
    pick(
        format!("Dışa aktarılan kopyası ({path}) silinmez."),
        format!("Its exported copy ({path}) is not deleted."),
    )
}

pub fn short_deleted(number: i64) -> String {
    pick(
        format!("Short {number} silindi."),
        format!("Deleted short {number}."),
    )
}

pub fn added(id: i64) -> String {
    pick(
        format!("#{id} eklendi ve sıraya alındı."),
        format!("Added #{id} and queued it."),
    )
}

pub fn already_added(id: i64) -> String {
    pick(
        format!("Bu yayın zaten ekli (#{id})."),
        format!("This stream is already added (#{id})."),
    )
}

pub fn noted(reason: RejectReason) -> String {
    pick(
        format!("Not alındı: {}", self::reason(reason)),
        format!("Noted: {}", self::reason(reason)),
    )
}

const MONTHS_TR: [&str; 12] = [
    "Oca", "Şub", "Mar", "Nis", "May", "Haz", "Tem", "Ağu", "Eyl", "Eki", "Kas", "Ara",
];
const MONTHS_EN: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `2026-12-12T…` as "12 Ara".
pub fn day(timestamp: &str) -> String {
    let month = timestamp.get(5..7).and_then(|m| m.parse::<usize>().ok());
    let day = timestamp.get(8..10).and_then(|d| d.parse::<u32>().ok());
    match (month, day) {
        (Some(month @ 1..=12), Some(day)) => {
            let months = pick(MONTHS_TR, MONTHS_EN);
            format!("{day} {}", months[month - 1])
        }
        _ => timestamp.to_string(),
    }
}

pub fn lesson(lesson: &Lesson) -> String {
    match lesson {
        Lesson::MaxLength { seconds, was, .. } => pick(
            format!("Bundan sonra shortlar en fazla {seconds:.0} sn olacak ({was:.0} sn yerine)."),
            format!("Shorts will be at most {seconds:.0} s from now on (instead of {was:.0} s)."),
        ),
        Lesson::Boring {
            min_score: Some((score, was)),
            ..
        } => pick(
            format!(
                "Bundan sonra en az {score} puan gerekecek ({was} yerine) ve ilk saniyelerde dikkat çeken anlar aranacak."
            ),
            format!(
                "Shorts now need a score of {score} (instead of {was}) and a hook in the first seconds."
            ),
        ),
        Lesson::Boring {
            min_score: None, ..
        } => pick(
            "Bundan sonra ilk saniyelerde dikkat çeken anlar aranacak.".into(),
            "From now on, shorts need a hook in the first seconds.".into(),
        ),
        Lesson::Padding { seconds, .. } => pick(
            format!(
                "Her shortun başına ve sonuna {seconds:.1} sn eklenecek; kesimler cümle sınırlarına oturtulacak."
            ),
            format!("{seconds:.1} s more at both ends of each short, cut at whole sentences."),
        ),
        Lesson::Avoid { topics, .. } => pick(
            format!(
                "Şu konular bundan sonra önerilmeyecek: {}.",
                topics.join(", ")
            ),
            format!(
                "Topics like these will not be suggested again: {}.",
                topics.join(", ")
            ),
        ),
        Lesson::Notes { count } => pick(
            format!("{count} ret notu Claude'a olduğu gibi iletilecek."),
            format!("{count} rejection notes will reach Claude as written."),
        ),
        Lesson::NotesLeftOut { count } => pick(
            format!(
                "{count} ret notu iletilmeyecek (notlardan öğrenme kapalı ya da not çok uzun)."
            ),
            format!(
                "{count} rejection notes will not reach Claude (learning from notes is off, or they are too long)."
            ),
        ),
        Lesson::NotLearned {
            count,
            needed: Some(needed),
            ..
        } => pick(
            format!("Kaydedildi. Bundan öğrenmek için {needed} ret gerekiyor; şimdilik {count}."),
            format!("Saved. Berber learns from this after {needed} rejections; {count} so far."),
        ),
        Lesson::NotLearned { needed: None, .. } => pick(
            "Reddedildi olarak kaydedildi.".into(),
            "Saved as rejected.".into(),
        ),
    }
}

pub fn message(message: &Message) -> String {
    match message {
        Message::At {
            at_s,
            total_s: Some(total),
        } => format!("{} / {}", clock(*at_s), clock(*total)),
        Message::At {
            at_s,
            total_s: None,
        } => clock(*at_s),
        Message::ChoosingFormat => pick("biçim seçiliyor", "choosing a format").into(),
        Message::Downloading {
            done,
            total,
            total_is_estimate,
            left_s,
            ..
        } => {
            let bytes = berber_core::paths::human_bytes;
            let mut text = match (done, total) {
                (Some(done), Some(total)) => {
                    let about = if *total_is_estimate { "~" } else { "" };
                    format!("{} / {about}{}", bytes(*done), bytes(*total))
                }
                (Some(done), None) => bytes(*done),
                _ => pick("indiriliyor", "downloading").into(),
            };
            if let Some(left) = left_s {
                text.push_str(&pick(
                    format!(" · ~{} kaldı", seconds(*left)),
                    format!(" · ~{} left", seconds(*left)),
                ));
            }
            text
        }
        Message::FinishingDownload => pick("indirme bitiriliyor", "finishing the download").into(),
        Message::FetchingChat { messages, at_s } => pick(
            format!("{messages} mesaj · {}", clock(*at_s)),
            format!("{messages} messages · {}", clock(*at_s)),
        ),
        Message::ChatFetched { messages } => {
            pick(format!("{messages} mesaj"), format!("{messages} messages"))
        }
        Message::NoChat => pick("bu kaynağın chat'i yok", "no chat for this source").into(),
        Message::Transcribed { words, .. } => {
            pick(format!("{words} kelime"), format!("{words} words"))
        }
        Message::MeasuringLoudness => pick("ses seviyesi ölçülüyor", "measuring loudness").into(),
        Message::SignalsMeasured {
            chat_bursts,
            loud_stretches,
            ..
        } => pick(
            format!("{chat_bursts} chat patlaması, {loud_stretches} yüksek sesli an"),
            format!("{chat_bursts} chat bursts, {loud_stretches} loud stretches"),
        ),
        Message::WindowsRead { done, total } => pick(
            format!("{done} / {total} parça okundu"),
            format!("{done} of {total} windows read"),
        ),
        Message::MomentsFound {
            worth_cutting,
            windows,
            ..
        } => pick(
            format!("{windows} parçada {worth_cutting} aday an"),
            format!("{worth_cutting} candidates in {windows} windows"),
        ),
        Message::CandidatesCut { done, total } => pick(
            format!("{done} / {total} aday kesildi"),
            format!("{done} of {total} candidates cut"),
        ),
        Message::FindingChatMessages => pick(
            "shortların cevapladığı mesajlar bulunuyor",
            "finding the chat messages shorts answer",
        )
        .into(),
        Message::ShortsMade {
            shorts, candidates, ..
        } => pick(
            format!("{candidates} adaydan {shorts} short"),
            format!("{shorts} shorts from {candidates} candidates"),
        ),
        Message::FramingMoment { done, total } => pick(
            format!("{done} / {total} an"),
            format!("moment {done} of {total}"),
        ),
        Message::OnlyLayout { layout } => pick(
            format!("tek yerleşim: {}", self::layout(*layout)),
            format!("only layout: {}", self::layout(*layout)),
        ),
        Message::ShortsLookedAt { done, total } => pick(
            format!("{done} / {total} short incelendi"),
            format!("{done} of {total} shorts looked at"),
        ),
        Message::LayoutsChosen { done, total } => pick(
            format!("{done} / {total} short için seçildi"),
            format!("{done} of {total} shorts chosen"),
        ),
        Message::LayoutsCounted { counts, .. } => counts
            .iter()
            .map(|(layout, n)| format!("{n} {}", self::layout(*layout)))
            .collect::<Vec<_>>()
            .join(", "),
        Message::RenderingShort { number, total } => pick(
            format!("{number} / {total} short"),
            format!("short {number} of {total}"),
        ),
    }
}

pub fn error(kind: ErrorKind) -> &'static str {
    use ErrorKind as E;
    match kind {
        E::NoHome => pick(
            "Dosyaları tutacak bir ev klasörü bulunamadı; BERBER_HOME ayarla.",
            "No home folder to keep files in; set BERBER_HOME.",
        ),
        E::Io => pick(
            "Bir dosya okunamadı ya da yazılamadı.",
            "A file could not be read or written.",
        ),
        E::Database => pick(
            "Veritabanı okunamadı ya da yazılamadı.",
            "The database could not be read or written.",
        ),
        E::DatabaseTooNew => pick(
            "Veritabanı Berber'in daha yeni bir sürümüyle yapılmış.",
            "The database was made by a newer Berber.",
        ),
        E::ConfigInvalid => pick(
            "Ayar dosyası okunamıyor.",
            "The settings file cannot be read.",
        ),
        E::UnknownSetting => pick("Bilinmeyen bir ayar.", "Unknown setting."),
        E::InvalidSetting => pick(
            "Bu ayar bu değeri almıyor.",
            "This setting does not take that value.",
        ),
        E::UnrecognizedSource => pick(
            "Bu bir Twitch yayın linki ya da video dosyası değil.",
            "This is not a Twitch VOD link or a video file.",
        ),
        E::UnsupportedSource => pick(
            "Bu sitenin yayınları henüz desteklenmiyor; Twitch linki ya da video dosyası kullan.",
            "Streams from this site are not supported yet; use a Twitch link or a video file.",
        ),
        E::FileMissing => pick(
            "Gereken bir dosya yok.",
            "A file that is needed is missing.",
        ),
        E::NotAFile => pick(
            "Bu bir klasör, video dosyası değil.",
            "This is a folder, not a video file.",
        ),
        E::PathNotUtf8 => pick("Dosya yolu okunamıyor.", "The file path cannot be read."),
        E::StreamNotFound => pick("Yayın bulunamadı.", "The stream was not found."),
        E::UnknownStage => pick("Bilinmeyen bir aşama.", "Unknown stage."),
        E::StreamNotDone => pick(
            "Yayın henüz bitmedi; videosu hâlâ gerekli.",
            "The stream is not done yet; its video is still needed.",
        ),
        E::OwnFile => pick(
            "Bu senin dosyan; Berber onu asla silmez.",
            "This is your own file; Berber never deletes it.",
        ),
        E::StreamRunning => pick(
            "Bu yayın işleniyor; bitmesini bekle ya da durdur.",
            "This stream is being processed; wait for it or stop it.",
        ),
        E::PlatformUnsupported => pick(
            "Bu sistem için araç indirilemiyor; kendin kur.",
            "Berber cannot download this tool for your system; install it yourself.",
        ),
        E::FfmpegOnMacos => pick(
            "ffmpeg kurulu değil; `brew install ffmpeg` ile kur.",
            "ffmpeg is not installed; install it with `brew install ffmpeg`.",
        ),
        E::Network => pick("Siteye ulaşılamadı.", "The website could not be reached."),
        E::DownloadFailed => pick("İndirme yarıda kesildi.", "The download broke off."),
        E::BadDownload => pick(
            "İndirilen dosya eksik ya da bozuk.",
            "The download arrived incomplete or altered.",
        ),
        E::ToolMissing => pick(
            "ffmpeg ya da yt-dlp kurulu değil.",
            "ffmpeg or yt-dlp is not installed.",
        ),
        E::ToolFailed => pick(
            "ffmpeg ya da yt-dlp hata verdi.",
            "ffmpeg or yt-dlp stopped with an error.",
        ),
        E::ToolOutput => pick(
            "Bir aracın çıktısı okunamadı.",
            "A tool's output could not be read.",
        ),
        E::Cancelled => pick("Durduruldu.", "Stopped."),
        E::VideoMissing => pick(
            "Video dosyası taşınmış ya da silinmiş.",
            "The video file was moved or deleted.",
        ),
        E::DiskFull => pick("Diskte yeterli yer yok.", "Not enough free disk space."),
        E::ChatUnavailable => pick(
            "Chat geçmişi alınamadı.",
            "The chat replay could not be fetched.",
        ),
        E::CorruptFile => pick(
            "Daha önce yazılan bir dosya bozuk.",
            "A file written earlier is corrupt.",
        ),
        E::SpeechModelMissing => pick(
            "Konuşma modeli indirilmemiş; Ayarlar'dan indirip yeniden dene.",
            "The speech model is not downloaded; download it in Settings, then retry.",
        ),
        E::SpeechModelInUse => pick(
            "Model şu an yazıya dökmede kullanılıyor; bitmesini bekle ya da durdur.",
            "A transcription is using the model; wait for it or stop it.",
        ),
        E::Speech => pick(
            "Konuşma tanıma başarısız oldu.",
            "Speech recognition failed.",
        ),
        E::AudioFormat => pick(
            "Ses dosyası beklenen biçimde değil.",
            "The audio file is not in the expected format.",
        ),
        E::FaceDetection => pick("Yüz bulma başarısız oldu.", "Face detection failed."),
        E::EditTooNew => pick(
            "Düzenleme dosyası daha yeni bir Berber ile yazılmış.",
            "The edit file was written by a newer Berber.",
        ),
        E::InvalidEdit => pick("Düzenleme geçersiz.", "The edit is not valid."),
        E::ShortNotFound => pick("Short bulunamadı.", "The short was not found."),
        E::EmptyTitle => pick("Başlık boş olamaz.", "A title cannot be empty."),
        E::NotRendered => pick(
            "Short henüz render edilmedi.",
            "The short is not rendered yet.",
        ),
        E::Render => pick("Render başarısız oldu.", "Rendering failed."),
        E::NoEncoder => pick(
            "Bu sistemde çalışan bir H.264 kodlayıcı yok.",
            "No H.264 encoder works on this system.",
        ),
        E::NoApiKey => pick(
            "Claude API anahtarı girilmemiş.",
            "There is no Claude API key.",
        ),
        E::InvalidApiKey => pick(
            "Claude API anahtarı geçersiz.",
            "The Claude API key is not valid.",
        ),
        E::ApiPermission => pick(
            "API anahtarının bu işe izni yok.",
            "The API key is not allowed to do this.",
        ),
        E::OutOfCredit => pick(
            "Anthropic hesabında kredi kalmadı.",
            "The Anthropic account is out of credit.",
        ),
        E::RateLimited => pick(
            "Çok fazla istek; biraz sonra tekrar dene.",
            "Too many requests; try again shortly.",
        ),
        E::Overloaded => pick(
            "Claude şu an çok yoğun; birkaç dakika sonra dene.",
            "Claude is overloaded; try again in a few minutes.",
        ),
        E::LlmServer => pick(
            "Claude sunucusu hata verdi.",
            "Claude's server had an error.",
        ),
        E::Refused => pick(
            "Claude cevap vermeyi reddetti.",
            "Claude declined to answer.",
        ),
        E::AnswerCutOff => pick(
            "Claude'un cevabı yarıda kesildi.",
            "Claude's answer was cut off.",
        ),
        E::RequestTooLong => pick(
            "İstek Claude için çok uzun.",
            "The request is too long for Claude.",
        ),
        E::LlmNetwork => pick("Claude'a ulaşılamadı.", "Claude could not be reached."),
        E::LlmTimeout => pick(
            "Claude zamanında cevap vermedi.",
            "Claude did not answer in time.",
        ),
        E::BadRequest => pick(
            "Claude isteği kabul etmedi.",
            "Claude did not accept the request.",
        ),
        E::ClaudeCodeMissing => pick("Claude Code kurulu değil.", "Claude Code is not installed."),
        E::ClaudeCodeLoggedOut => pick(
            "Claude Code'a giriş yapman gerekiyor.",
            "Claude Code needs you to log in.",
        ),
        E::UsageLimit => pick(
            "Claude kullanım sınırına ulaşıldı.",
            "The Claude usage limit is reached.",
        ),
        E::ClaudeCodeTools => pick(
            "Claude Code araçları çalışmadı.",
            "Claude Code's tools did not work.",
        ),
        E::ClaudeCodeFailed => pick("Claude Code hata verdi.", "Claude Code failed."),
        E::BadAnswer => pick(
            "Claude'un cevabı beklenen biçimde değil.",
            "Claude's answer had the wrong shape.",
        ),
        E::Keyring => pick(
            "Sistem anahtarlığı kullanılamıyor.",
            "The system keyring is not available.",
        ),
    }
}

pub fn card_seconds(seconds: f64) -> String {
    let n = crate::format::score(seconds);
    pick(format!("{n} sn"), format!("{n} s"))
}

pub fn end_card_note(seconds: f64) -> String {
    let n = crate::format::score(seconds);
    pick(
        format!("Her short'un sonuna {n} saniyelik bir kart eklenir."),
        format!("A {n}-second card goes at the end of every short."),
    )
}

pub fn end_card_on(seconds: f64) -> String {
    pick(
        format!("Kapanış kartı açık · {}", card_seconds(seconds)),
        format!("End card on · {}", card_seconds(seconds)),
    )
}

pub fn brand_choice(label: &str, count: usize) -> String {
    format!("{label} ({count})")
}

pub fn brand_apply_button(count: usize) -> String {
    pick(
        format!("{count} short'a uygula"),
        match count {
            1 => "Apply to 1 short".to_string(),
            n => format!("Apply to {n} shorts"),
        },
    )
}

pub fn brand_applied(count: usize) -> String {
    pick(
        format!("{count} short güncellendi; yeniden render edilene kadar eski hâlleriyle kalırlar. Render'ı Onaylananlar ekranından ya da editörden başlatabilirsin."),
        match count {
            1 => "1 short updated; it keeps its old video until it is rendered again. Start the render from the Approved screen or the editor.".to_string(),
            n => format!("{n} shorts updated; they keep their old videos until they are rendered again. Start the renders from the Approved screen or the editor."),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_has_words_in_both_languages() {
        for key in K::ALL {
            let (tr, en) = key.words();
            assert!(!tr.is_empty() && !en.is_empty(), "{key:?}");
        }
    }

    /// One test, because the language is process-wide and tests run in parallel.
    #[test]
    fn words_follow_the_language() {
        for name in ErrorKind::NAMES {
            let kind = ErrorKind::parse(name).unwrap();
            set_language(Language::Turkish);
            let tr = error(kind);
            set_language(Language::English);
            let en = error(kind);
            assert!(!tr.is_empty() && !en.is_empty() && tr != en, "{name}");
        }
        set_language(Language::Turkish);
        assert_eq!(day("2026-12-08T10:00:00Z"), "8 Ara");
        set_language(Language::English);
        assert_eq!(day("2026-03-21 09:00:00"), "21 Mar");
        assert_eq!(day("garbage"), "garbage");
    }
}
