//! Python exception classes with botasaurus's names (`exceptions.py`), and the `Error` → exception mapping.

use gc_utils::{Error, ErrorKind};
use pyo3::create_exception;
use pyo3::exceptions::{
    PyException, PyFileNotFoundError, PyKeyError, PyNotImplementedError, PyRuntimeError,
    PyTimeoutError, PyValueError,
};
use pyo3::prelude::*;

create_exception!(_native, DriverException, PyException);
macro_rules! exceptions {
    ($($name:ident),* $(,)?) => {
        $( create_exception!(_native, $name, DriverException); )*
        pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
            m.add("DriverException", m.py().get_type::<DriverException>())?;
            $( m.add(stringify!($name), m.py().get_type::<$name>())?; )*
            Ok(())
        }
        /// Every exception class by Python name (for `must_raise_exceptions`).
        #[allow(dead_code)]
        pub const NAMES: &[&str] = &["DriverException", $(stringify!($name)),*];
    };
}
exceptions!(
    UnavailableMethodError,
    GoogleCookieConsentException,
    IframeNotFoundException,
    NoProfileException,
    InvalidProfileException,
    ElementWithTextNotFoundException,
    ElementWithSelectorNotFoundException,
    InputElementForLabelNotFoundException,
    CheckboxElementForLabelNotFoundException,
    PageNotFoundException,
    CloudflareDetectionException,
    ElementInitializationException,
    NoSuchElementExistsException,
    ShadowRootClosedException,
    DetachedElementException,
    ElementPositionNotFoundException,
    ElementPositionException,
    ElementScreenshotException,
    ScreenshotException,
    InvalidFilenameException,
    ChromeException,
    JavascriptException,
    JavascriptSyntaxException,
    JavascriptRuntimeException,
);

/// Python class name → `ErrorKind` (for `must_raise_exceptions=[...]`).
pub fn kind_of(name: &str) -> Option<ErrorKind> {
    Some(match name {
        "DriverException" => ErrorKind::Driver,
        "UnavailableMethodError" => ErrorKind::UnavailableMethod,
        "GoogleCookieConsentException" => ErrorKind::GoogleCookieConsent,
        "IframeNotFoundException" => ErrorKind::IframeNotFound,
        "NoProfileException" => ErrorKind::NoProfile,
        "InvalidProfileException" => ErrorKind::InvalidProfile,
        "ElementWithTextNotFoundException" => ErrorKind::ElementWithTextNotFound,
        "ElementWithSelectorNotFoundException" => ErrorKind::ElementWithSelectorNotFound,
        "InputElementForLabelNotFoundException" => ErrorKind::InputElementForLabelNotFound,
        "CheckboxElementForLabelNotFoundException" => ErrorKind::CheckboxElementForLabelNotFound,
        "PageNotFoundException" => ErrorKind::PageNotFound,
        "CloudflareDetectionException" => ErrorKind::CloudflareDetection,
        "ElementInitializationException" => ErrorKind::ElementInitialization,
        "NoSuchElementExistsException" => ErrorKind::NoSuchElementExists,
        "ShadowRootClosedException" => ErrorKind::ShadowRootClosed,
        "DetachedElementException" => ErrorKind::DetachedElement,
        "ElementPositionNotFoundException" => ErrorKind::ElementPositionNotFound,
        "ElementPositionException" => ErrorKind::ElementPosition,
        "ElementScreenshotException" => ErrorKind::ElementScreenshot,
        "ScreenshotException" => ErrorKind::Screenshot,
        "InvalidFilenameException" => ErrorKind::InvalidFilename,
        "ChromeException" => ErrorKind::Chrome,
        "JavascriptException" => ErrorKind::Javascript,
        "JavascriptSyntaxException" => ErrorKind::JavascriptSyntax,
        "JavascriptRuntimeException" => ErrorKind::JavascriptRuntime,
        _ => return None,
    })
}

pub fn err(e: Error) -> PyErr {
    let m = e.to_string();
    match e.kind() {
        ErrorKind::Driver => DriverException::new_err(m),
        ErrorKind::UnavailableMethod => UnavailableMethodError::new_err(m),
        ErrorKind::GoogleCookieConsent => GoogleCookieConsentException::new_err(m),
        ErrorKind::IframeNotFound => IframeNotFoundException::new_err(m),
        ErrorKind::NoProfile => NoProfileException::new_err(m),
        ErrorKind::InvalidProfile => InvalidProfileException::new_err(m),
        ErrorKind::ElementWithTextNotFound => ElementWithTextNotFoundException::new_err(m),
        ErrorKind::ElementWithSelectorNotFound => ElementWithSelectorNotFoundException::new_err(m),
        ErrorKind::InputElementForLabelNotFound => {
            InputElementForLabelNotFoundException::new_err(m)
        }
        ErrorKind::CheckboxElementForLabelNotFound => {
            CheckboxElementForLabelNotFoundException::new_err(m)
        }
        ErrorKind::PageNotFound => PageNotFoundException::new_err(m),
        ErrorKind::CloudflareDetection => CloudflareDetectionException::new_err(m),
        ErrorKind::ElementInitialization => ElementInitializationException::new_err(m),
        ErrorKind::NoSuchElementExists => NoSuchElementExistsException::new_err(m),
        ErrorKind::ShadowRootClosed => ShadowRootClosedException::new_err(m),
        ErrorKind::DetachedElement => DetachedElementException::new_err(m),
        ErrorKind::ElementPositionNotFound => ElementPositionNotFoundException::new_err(m),
        ErrorKind::ElementPosition => ElementPositionException::new_err(m),
        ErrorKind::ElementScreenshot => ElementScreenshotException::new_err(m),
        ErrorKind::Screenshot => ScreenshotException::new_err(m),
        ErrorKind::InvalidFilename => InvalidFilenameException::new_err(m),
        ErrorKind::Chrome => ChromeException::new_err(m),
        ErrorKind::Javascript => JavascriptException::new_err(m),
        ErrorKind::JavascriptSyntax => JavascriptSyntaxException::new_err(m),
        ErrorKind::JavascriptRuntime => JavascriptRuntimeException::new_err(m),
        ErrorKind::Value => PyValueError::new_err(m),
        ErrorKind::Runtime => PyRuntimeError::new_err(m),
        ErrorKind::Timeout => PyTimeoutError::new_err(m),
        ErrorKind::CacheMiss => PyKeyError::new_err(m),
        ErrorKind::Unimplemented => PyNotImplementedError::new_err(m),
        ErrorKind::Io => PyFileNotFoundError::new_err(m),
        _ => PyRuntimeError::new_err(m),
    }
}
