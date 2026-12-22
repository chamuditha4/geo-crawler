use thiserror::Error;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// The single geo-crawler error type. Variants mirror the Python exception
/// classes where one exists (`NotFoundException`, `CacheMissException`, ...).
#[derive(Debug, Error)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Csv(#[from] csv::Error),
    #[error("{0}")]
    Excel(String),
    /// Python: `CacheMissException`
    #[error("Cache miss for key: '{0}'")]
    CacheMiss(String),
    /// Python: `NotFoundException`
    #[error("{}", match link { Some(l) => format!("Not found for link: {l}"), None => "Not Found".to_string() })]
    NotFound {
        link: Option<String>,
        raise_maximum_1_time: bool,
        raised_once: bool,
    },
    /// Feature not implemented yet (tracked in PROGRESS.md). Never a fake success.
    #[error("not implemented: {0}")]
    Unimplemented(String),
    /// Python: `ValueError`
    #[error("{0}")]
    Value(String),
    /// Python: `RuntimeError`
    #[error("{0}")]
    Runtime(String),
    /// Python: `DriverException`
    #[error("{0}")]
    Driver(String),
    /// Python: `UnavailableMethodError`
    #[error("{0}")]
    UnavailableMethod(String),
    /// Python: `GoogleCookieConsentException`
    #[error("Unable to consent to Google cookies.")]
    GoogleCookieConsent,
    /// Python: `IframeNotFoundException`
    #[error("Iframe {0} does not exist in the targets.")]
    IframeNotFound(String),
    /// Python: `NoProfileException`
    #[error("No profile provided.")]
    NoProfile,
    /// Python: `InvalidProfileException`
    #[error("Invalid profile format. Profile must be a dictionary or None.")]
    InvalidProfile,
    /// Python: `ElementWithTextNotFoundException`
    #[error("Cannot find element containing text: '{0}'.")]
    ElementWithTextNotFound(String),
    /// Python: `ElementWithSelectorNotFoundException`
    #[error("Cannot find element with selector: '{0}'.")]
    ElementWithSelectorNotFound(String),
    /// Python: `InputElementForLabelNotFoundException`
    #[error("Cannot find input element for label: '{0}'.")]
    InputElementForLabelNotFound(String),
    /// Python: `CheckboxElementForLabelNotFoundException`
    #[error("Cannot find checkbox element for label: '{0}'.")]
    CheckboxElementForLabelNotFound(String),
    /// Python: `PageNotFoundException`
    #[error("{}", match wait { Some(w) if *w != 0.0 => format!("Page '{target}' not found within the specified wait time of {w} seconds."), _ => format!("Page '{target}' not found.") })]
    PageNotFound { target: String, wait: Option<f64> },
    /// Python: `CloudflareDetectionException`
    #[error("Cloudflare has detected us.")]
    CloudflareDetection,
    /// Python: `ElementInitializationException`
    #[error("{0}")]
    ElementInitialization(String),
    /// Python: `NoSuchElementExistsException`
    #[error("Element does not exist in the DOM")]
    NoSuchElementExists,
    /// Python: `ShadowRootClosedException`
    #[error("Unable to access Shadow Root because it is closed.")]
    ShadowRootClosed,
    /// Python: `DetachedElementException`
    #[error("Element has been removed and currently not connected to DOM.")]
    DetachedElement,
    /// Python: `ElementPositionNotFoundException`
    #[error("Could not find position for {0}.")]
    ElementPositionNotFound(String),
    /// Python: `ElementPositionException`
    #[error(
        "Could not determine position of element. Probably because it's not in view or hidden."
    )]
    ElementPosition,
    /// Python: `ElementScreenshotException`
    #[error("Could not take screenshot. The page may not have finished loading yet.")]
    ElementScreenshot,
    /// Python: `ScreenshotException`
    #[error("Could not take screenshot. The page may not have finished loading yet.")]
    Screenshot,
    /// Python: `InvalidFilenameException`
    #[error("Invalid filename: '{0}'.")]
    InvalidFilename(String),
    /// Python: `ChromeException`
    #[error("{}", match code { Some(c) => format!("{message} [code: {c}]"), None => message.clone() })]
    Chrome { code: Option<i64>, message: String },
    /// Python: `JavascriptException`
    #[error("{0}")]
    Javascript(String),
    /// Python: `JavascriptSyntaxException`
    #[error("{0}")]
    JavascriptSyntax(String),
    /// Python: `JavascriptRuntimeException`
    #[error("{0}")]
    JavascriptRuntime(String),
    /// Python: `TimeoutError`
    #[error("{0}")]
    Timeout(String),
    /// Python: `requests.exceptions.RequestException` (connection, TLS, timeout, ...).
    #[error("{0}")]
    Request(String),
    /// Python: `requests.exceptions.HTTPError` (from `Response.raise_for_status()`).
    #[error("{message}")]
    HttpStatus { status: u16, message: String },
    /// Any error raised by user code.
    #[error("{0}")]
    Custom(String),
}

/// Fieldless discriminant of [`Error`]; used by `must_raise_exceptions`
/// (Python matches those with `isinstance`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    Io,
    Json,
    Csv,
    Excel,
    CacheMiss,
    NotFound,
    Unimplemented,
    Value,
    Runtime,
    Custom,
    Request,
    HttpStatus,
    Driver,
    UnavailableMethod,
    GoogleCookieConsent,
    IframeNotFound,
    NoProfile,
    InvalidProfile,
    ElementWithTextNotFound,
    ElementWithSelectorNotFound,
    InputElementForLabelNotFound,
    CheckboxElementForLabelNotFound,
    PageNotFound,
    CloudflareDetection,
    ElementInitialization,
    NoSuchElementExists,
    ShadowRootClosed,
    DetachedElement,
    ElementPositionNotFound,
    ElementPosition,
    ElementScreenshot,
    Screenshot,
    InvalidFilename,
    Chrome,
    Javascript,
    JavascriptSyntax,
    JavascriptRuntime,
    Timeout,
}

impl Error {
    pub fn kind(&self) -> ErrorKind {
        match self {
            Error::Io(_) => ErrorKind::Io,
            Error::Json(_) => ErrorKind::Json,
            Error::Csv(_) => ErrorKind::Csv,
            Error::Excel(_) => ErrorKind::Excel,
            Error::CacheMiss(_) => ErrorKind::CacheMiss,
            Error::NotFound { .. } => ErrorKind::NotFound,
            Error::Unimplemented(_) => ErrorKind::Unimplemented,
            Error::Value(_) => ErrorKind::Value,
            Error::Runtime(_) => ErrorKind::Runtime,
            Error::Custom(_) => ErrorKind::Custom,
            Error::Request(_) => ErrorKind::Request,
            Error::HttpStatus { .. } => ErrorKind::HttpStatus,
            Error::Driver(_) => ErrorKind::Driver,
            Error::UnavailableMethod(_) => ErrorKind::UnavailableMethod,
            Error::GoogleCookieConsent => ErrorKind::GoogleCookieConsent,
            Error::IframeNotFound(_) => ErrorKind::IframeNotFound,
            Error::NoProfile => ErrorKind::NoProfile,
            Error::InvalidProfile => ErrorKind::InvalidProfile,
            Error::ElementWithTextNotFound(_) => ErrorKind::ElementWithTextNotFound,
            Error::ElementWithSelectorNotFound(_) => ErrorKind::ElementWithSelectorNotFound,
            Error::InputElementForLabelNotFound(_) => ErrorKind::InputElementForLabelNotFound,
            Error::CheckboxElementForLabelNotFound(_) => ErrorKind::CheckboxElementForLabelNotFound,
            Error::PageNotFound { .. } => ErrorKind::PageNotFound,
            Error::CloudflareDetection => ErrorKind::CloudflareDetection,
            Error::ElementInitialization(_) => ErrorKind::ElementInitialization,
            Error::NoSuchElementExists => ErrorKind::NoSuchElementExists,
            Error::ShadowRootClosed => ErrorKind::ShadowRootClosed,
            Error::DetachedElement => ErrorKind::DetachedElement,
            Error::ElementPositionNotFound(_) => ErrorKind::ElementPositionNotFound,
            Error::ElementPosition => ErrorKind::ElementPosition,
            Error::ElementScreenshot => ErrorKind::ElementScreenshot,
            Error::Screenshot => ErrorKind::Screenshot,
            Error::InvalidFilename(_) => ErrorKind::InvalidFilename,
            Error::Chrome { .. } => ErrorKind::Chrome,
            Error::Javascript(_) => ErrorKind::Javascript,
            Error::JavascriptSyntax(_) => ErrorKind::JavascriptSyntax,
            Error::JavascriptRuntime(_) => ErrorKind::JavascriptRuntime,
            Error::Timeout(_) => ErrorKind::Timeout,
        }
    }

    /// Wrap any error type as [`Error::Custom`].
    pub fn custom(e: impl std::fmt::Display) -> Self {
        Error::Custom(e.to_string())
    }

    /// Python: `NotFoundException(link, raise_maximum_1_time=True)`
    pub fn not_found(link: Option<&str>) -> Self {
        Error::NotFound {
            link: link.map(str::to_string),
            raise_maximum_1_time: true,
            raised_once: false,
        }
    }
}
