pub use gpui_kit::assets::IconName as I;
use gpui_kit::{AssetSource, Result, SharedString};

gpui_kit::assets::icon_assets!(
    Mine,
    [
        Archive,
        ArrowLeft,
        Check,
        ChevronDown,
        ChevronRight,
        ChevronUp,
        CircleAlert,
        CircleCheck,
        CloudOff,
        Ellipsis,
        ExternalLink,
        File,
        FilePen,
        FileText,
        Folder,
        FolderInput,
        Forward,
        Image,
        ImageOff,
        Inbox,
        ListFilter,
        LoaderCircle,
        LockKeyhole,
        Mail,
        MailOpen,
        MailPlus,
        MailX,
        Moon,
        OctagonAlert,
        Paperclip,
        Plus,
        Quote,
        RefreshCw,
        Reply,
        ReplyAll,
        Search,
        Send,
        Settings,
        ShieldAlert,
        SquarePen,
        Star,
        Sun,
        Trash,
        TriangleAlert,
        Undo2,
        UserPlus,
        X,
        Download,
        Minus,
        Maximize2,
        Keyboard
    ]
);

/// Our icons first, then the ones the widgets use themselves.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if path == "liham/star-filled.svg" {
            return Ok(Some(std::borrow::Cow::Borrowed(include_bytes!("../assets/star-filled.svg"))));
        }
        if path == "liham/logo.svg" {
            return Ok(Some(std::borrow::Cow::Borrowed(include_bytes!("../../../packaging/liham.svg"))));
        }
        match Mine.load(path)? {
            Some(b) => Ok(Some(b)),
            None => gpui_kit::assets::Assets.load(path),
        }
    }
    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}
