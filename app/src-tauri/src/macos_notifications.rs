//! Desktop notifications through Apple's UserNotifications framework on
//! macOS (§8.5).
//!
//! The notification plugin reports clicks on macOS by keeping a thread per
//! notification and polling Notification Center every half second until the
//! notification goes away. That kept the app busy while it sat in the menu
//! bar. Here a notification is posted once and a click arrives through the
//! notification center's delegate, so nothing waits or polls.
//!
//! `UNUserNotificationCenter` raises an Objective-C exception, which aborts
//! the process, when the executable is not inside an `.app` bundle
//! (`tauri dev`). The center is only touched once [`is_app_bundle`] holds;
//! otherwise [`post`] declines and the caller shows the notification through
//! the plugin without click tracking.
//!
//! The pure helpers below are cross-platform so their tests run everywhere.

use std::path::Path;

/// `UNNotificationDefaultActionIdentifier`: the user clicked the notification
/// itself rather than a button or the dismiss control.
pub const DEFAULT_ACTION: &str = "com.apple.UNNotificationDefaultActionIdentifier";

const IDENTIFIER_PREFIX: &str = "pr-nexus.notice.";

/// The request identifier that carries a click target id from `presence`.
pub fn request_identifier(id: i32) -> String {
    format!("{IDENTIFIER_PREFIX}{id}")
}

/// The click target id to open for a response, or `None` when the response
/// is not a click on the notification or names a notification we did not post.
pub fn clicked_notice(identifier: &str, action: &str) -> Option<i32> {
    if action != DEFAULT_ACTION {
        return None;
    }
    let digits = identifier.strip_prefix(IDENTIFIER_PREFIX)?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Whether the running executable is inside an application bundle, which
/// `UNUserNotificationCenter` requires.
pub fn is_app_bundle(bundle_path: &str, bundle_identifier: Option<&str>) -> bool {
    let has_identifier = bundle_identifier.is_some_and(|id| !id.trim().is_empty());
    let path = Path::new(bundle_path.trim_end_matches('/'));
    let is_app = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
    has_identifier && is_app
}

#[cfg(target_os = "macos")]
pub use native::{install, post};

#[cfg(target_os = "macos")]
mod native {
    use std::sync::{Once, OnceLock};

    use block2::{DynBlock, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{AnyThread, define_class, msg_send};
    use objc2_foundation::{NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
        UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
        UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };

    static BUNDLED: OnceLock<bool> = OnceLock::new();
    static INSTALL: Once = Once::new();

    define_class!(
        // SAFETY: NSObject has no subclassing requirements and `Delegate`
        // does not implement `Drop`.
        #[unsafe(super(NSObject))]
        #[name = "PRNexusNotificationDelegate"]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl UNUserNotificationCenterDelegate for Delegate {
            /// Show the banner, keep it in the list, and play the sound even
            /// while PR Nexus is the active app.
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                completion_handler: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                completion_handler.call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List
                    | UNNotificationPresentationOptions::Sound,));
            }

            /// A click opens the pull request or the list the notification
            /// named. The completion handler is always called.
            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(
                &self,
                _center: &UNUserNotificationCenter,
                response: &UNNotificationResponse,
                completion_handler: &DynBlock<dyn Fn()>,
            ) {
                let action = response.actionIdentifier().to_string();
                let identifier = response.notification().request().identifier().to_string();
                if let Some(id) = super::clicked_notice(&identifier, &action) {
                    crate::presence::open_notification_target(id);
                }
                completion_handler.call(());
            }
        }
    );

    impl Delegate {
        fn new() -> Retained<Self> {
            let this = Self::alloc().set_ivars(());
            // SAFETY: `init` is NSObject's designated initializer.
            unsafe { msg_send![super(this), init] }
        }
    }

    /// Whether this process runs from an `.app` bundle. Checked once; the
    /// notification center must not be touched when it is false.
    fn bundled() -> bool {
        *BUNDLED.get_or_init(|| {
            let bundle = NSBundle::mainBundle();
            let path = bundle.bundlePath().to_string();
            let identifier = bundle.bundleIdentifier().map(|id| id.to_string());
            let bundled = super::is_app_bundle(&path, identifier.as_deref());
            if !bundled {
                tracing::info!(
                    "not running from an app bundle; notification clicks are not tracked"
                );
            }
            bundled
        })
    }

    /// Sets the click delegate and asks for permission when the user has not
    /// decided yet. Neither waits. Does nothing outside an app bundle.
    pub fn install() {
        if !bundled() {
            return;
        }
        INSTALL.call_once(|| {
            let center = UNUserNotificationCenter::currentNotificationCenter();
            let delegate = Delegate::new();
            center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            // The center holds its delegate weakly; keep this one for the
            // life of the process.
            std::mem::forget(delegate);

            // The system prompts only while the user has not decided; later
            // calls return the stored answer without a prompt.
            let on_answer = RcBlock::new(|granted: Bool, _error: *mut NSError| {
                tracing::debug!(granted = granted.as_bool(), "notification authorization");
            });
            center.requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert
                    | UNAuthorizationOptions::Sound
                    | UNAuthorizationOptions::Badge,
                &on_answer,
            );
        });
    }

    /// Posts a notification whose click opens target `id`. Returns false,
    /// without touching the notification center, outside an app bundle.
    pub fn post(id: i32, title: &str, body: &str) -> bool {
        if !bundled() {
            return false;
        }
        install();
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        content.setSound(Some(&UNNotificationSound::defaultSound()));
        let identifier = NSString::from_str(&super::request_identifier(id));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &identifier,
            &content,
            None,
        );
        let on_added = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: the framework passes either null or a valid NSError
            // that lives for the duration of this call.
            if let Some(error) = unsafe { error.as_ref() } {
                tracing::warn!(error = %error.localizedDescription(), "desktop notification failed");
                crate::presence::forget_notification_target(id);
            }
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .addNotificationRequest_withCompletionHandler(&request, Some(&on_added));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_on_a_posted_notification_names_its_target() {
        let identifier = request_identifier(42);
        assert_eq!(clicked_notice(&identifier, DEFAULT_ACTION), Some(42));
    }

    #[test]
    fn dismissing_or_a_button_opens_nothing() {
        let identifier = request_identifier(7);
        assert_eq!(
            clicked_notice(
                &identifier,
                "com.apple.UNNotificationDismissActionIdentifier"
            ),
            None
        );
        assert_eq!(clicked_notice(&identifier, "reply"), None);
    }

    #[test]
    fn foreign_or_malformed_identifiers_open_nothing() {
        for identifier in [
            "",
            "pr-nexus.notice.",
            "pr-nexus.notice.-3",
            "pr-nexus.notice.+3",
            "pr-nexus.notice.3x",
            "pr-nexus.notice.99999999999",
            "other-app.notice.3",
            "3",
        ] {
            assert_eq!(
                clicked_notice(identifier, DEFAULT_ACTION),
                None,
                "{identifier}"
            );
        }
    }

    #[test]
    fn only_an_app_bundle_with_an_identifier_counts_as_bundled() {
        assert!(is_app_bundle(
            "/Applications/PR Nexus.app",
            Some("com.example.app")
        ));
        assert!(is_app_bundle(
            "/Applications/PR Nexus.APP/",
            Some("com.example.app")
        ));
        assert!(!is_app_bundle("/Applications/PR Nexus.app", None));
        assert!(!is_app_bundle("/Applications/PR Nexus.app", Some(" ")));
        assert!(!is_app_bundle(
            "/work/pr-nexus/target/debug",
            Some("com.example.app")
        ));
        assert!(!is_app_bundle("/work/pr-nexus/target/debug", None));
        assert!(!is_app_bundle("", Some("com.example.app")));
    }
}
