//! Notification Center through UNUserNotificationCenter, which only works inside an app bundle with an identifier
//! (AgentHub.app); a bare binary gets an error instead of a crash. The Dock badge through NSDockTile.

use std::cell::OnceCell;

use block2::RcBlock;
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, ProtocolObject},
};
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSError, NSObject, NSObjectProtocol, NSString, ns_string};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSettings,
    UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};

use super::{Alert, NotifyError, Target};

/// The `userInfo` key that carries the encoded [`Target`].
const TARGET_KEY: &str = "target";

struct DelegateIvars {
    clicks: async_channel::Sender<Target>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and the class does not implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "AgentHubNotificationDelegate"]
    #[ivars = DelegateIvars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion: &block2::DynBlock<dyn Fn()>,
        ) {
            if let Some(target) = target_of(response) {
                let _ = self.ivars().clicks.try_send(target);
            }
            completion.call(());
        }
    }
);

impl Delegate {
    fn new(clicks: async_channel::Sender<Target>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(DelegateIvars { clicks });
        // SAFETY: NSObject's designated initialiser.
        unsafe { msg_send![super(this), init] }
    }
}

thread_local! {
    /// The center holds its delegate weakly; this keeps it for the life of the app.
    static DELEGATE: OnceCell<Retained<Delegate>> = const { OnceCell::new() };
}

fn target_of(response: &UNNotificationResponse) -> Option<Target> {
    target_of_notification(&response.notification())
}

fn target_of_notification(notification: &objc2_user_notifications::UNNotification) -> Option<Target> {
    let info = notification.request().content().userInfo();
    let key: &AnyObject = ns_string!(TARGET_KEY);
    let value = info.objectForKey(key)?.downcast::<NSString>().ok()?;
    Target::decode(&value.to_string())
}

fn center() -> Result<Retained<UNUserNotificationCenter>, NotifyError> {
    if NSBundle::mainBundle().bundleIdentifier().is_none() {
        return Err(NotifyError("only available when AgentHub runs as AgentHub.app".into()));
    }
    Ok(UNUserNotificationCenter::currentNotificationCenter())
}

pub fn install(clicks: async_channel::Sender<Target>) -> Result<(), NotifyError> {
    let center = center()?;
    let delegate = Delegate::new(clicks);
    center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    DELEGATE.with(|cell| cell.set(delegate)).map_err(|_| NotifyError("installed twice".into()))
}

/// Shows the alert. The first time, macOS asks the person (the alert follows if they allow it); afterwards the alert
/// goes straight to the system, which shows it, files it quietly (provisional permission) or drops it (denied).
pub fn show(alert: &Alert) -> Result<(), NotifyError> {
    let center = center()?;
    let alert = alert.clone();
    let on_settings = RcBlock::new(move |settings: std::ptr::NonNull<UNNotificationSettings>| {
        let center = UNUserNotificationCenter::currentNotificationCenter();
        // SAFETY: the system hands valid settings for the duration of the callback.
        if unsafe { settings.as_ref() }.authorizationStatus() != UNAuthorizationStatus::NotDetermined {
            return add(&center, &alert);
        }
        let alert = alert.clone();
        let on_answer = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
            if granted.as_bool() {
                add(&UNUserNotificationCenter::currentNotificationCenter(), &alert);
            }
        });
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound | UNAuthorizationOptions::Badge,
            &on_answer,
        );
    });
    center.getNotificationSettingsWithCompletionHandler(&on_settings);
    Ok(())
}

fn add(center: &UNUserNotificationCenter, alert: &Alert) {
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(&alert.title));
    content.setBody(&NSString::from_str(&alert.body));
    if let Some(thread) = &alert.thread {
        content.setThreadIdentifier(&NSString::from_str(thread));
    }
    let target = NSString::from_str(&alert.target.encode());
    let info = NSDictionary::from_slices(&[ns_string!(TARGET_KEY)], &[&*target]);
    // SAFETY: a dictionary of strings is a dictionary of objects, which is what `userInfo` holds.
    let info: Retained<NSDictionary> = unsafe { Retained::cast_unchecked(info) };
    // SAFETY: the dictionary holds only property-list objects (strings), as `userInfo` requires.
    unsafe { content.setUserInfo(&info) };
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&alert.id), &content, None);
    center.addNotificationRequest_withCompletionHandler(&request, None);
}

pub fn withdraw(id: &str) -> Result<(), NotifyError> {
    let ids = NSArray::from_retained_slice(&[NSString::from_str(id)]);
    center()?.removeDeliveredNotificationsWithIdentifiers(&ids);
    Ok(())
}

pub fn set_badge(unread: u32) {
    let Some(main_thread) = MainThreadMarker::new() else { return };
    let label = crate::shell::tray::unread_label(unread).map(|l| NSString::from_str(&l));
    NSApplication::sharedApplication(main_thread).dockTile().setBadgeLabel(label.as_deref());
}

#[cfg(debug_assertions)]
pub fn delivered(wait: std::time::Duration) -> Result<Vec<(String, Option<Target>)>, NotifyError> {
    let center = center()?;
    let (sender, receiver) = std::sync::mpsc::channel();
    let answer = RcBlock::new(move |notifications: std::ptr::NonNull<NSArray<objc2_user_notifications::UNNotification>>| {
        // SAFETY: the system hands a valid array for the duration of the callback.
        let notifications = unsafe { notifications.as_ref() };
        let found = notifications
            .iter()
            .map(|n| (n.request().identifier().to_string(), target_of_notification(&n)))
            .collect::<Vec<_>>();
        let _ = sender.send(found);
    });
    center.getDeliveredNotificationsWithCompletionHandler(&answer);
    receiver.recv_timeout(wait).map_err(|_| NotifyError("Notification Center did not answer".into()))
}

/// Provisional permission: granted without asking, alerts go quietly to Notification Center. The live test uses it
/// because a CI runner cannot answer the real question; the real question stays a hand check.
#[cfg(debug_assertions)]
pub fn ask_permission(wait: std::time::Duration) -> Result<bool, NotifyError> {
    let center = center()?;
    let (sender, receiver) = std::sync::mpsc::channel();
    let on_answer = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
        let _ = sender.send(granted.as_bool());
    });
    center.requestAuthorizationWithOptions_completionHandler(
        UNAuthorizationOptions::Provisional | UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound | UNAuthorizationOptions::Badge,
        &on_answer,
    );
    receiver.recv_timeout(wait).map_err(|_| NotifyError("nobody answered the permission question".into()))
}
