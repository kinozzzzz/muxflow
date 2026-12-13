use std::sync::Arc;

use crate::platform::EventSink;

#[cfg(target_os = "linux")]
pub fn start(resumed: Arc<dyn EventSink>) {
    std::thread::Builder::new()
        .name("linux-power-events".into())
        .spawn(move || {
            let Ok(connection) = zbus::blocking::Connection::system() else {
                return;
            };
            let Ok(proxy) = zbus::blocking::Proxy::new(
                &connection,
                "org.freedesktop.login1",
                "/org/freedesktop/login1",
                "org.freedesktop.login1.Manager",
            ) else {
                return;
            };
            let Ok(signals) = proxy.receive_signal("PrepareForSleep") else {
                return;
            };
            for signal in signals {
                if matches!(signal.body().deserialize::<bool>(), Ok(false)) {
                    let _ = resumed.send_json(&());
                }
            }
        })
        .expect("spawn Linux power event listener");
}

#[cfg(target_os = "macos")]
pub fn start(resumed: Arc<dyn EventSink>) {
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSWorkspace, NSWorkspaceDidWakeNotification, NSWorkspaceSessionDidBecomeActiveNotification,
    };
    use objc2_foundation::{NSNotificationCenter, NSObjectProtocol};

    let center: Retained<NSNotificationCenter> =
        NSWorkspace::sharedWorkspace().notificationCenter();
    // SAFETY: these are immutable AppKit notification-name constants and the
    // process is linked against the minimum supported macOS AppKit.
    let names = unsafe {
        [
            NSWorkspaceDidWakeNotification,
            NSWorkspaceSessionDidBecomeActiveNotification,
        ]
    };
    for name in names {
        let resumed = Arc::clone(&resumed);
        let callback = RcBlock::new(move |_| {
            let _ = resumed.send_json(&());
        });
        let observer: Retained<objc2::runtime::ProtocolObject<dyn NSObjectProtocol>> = unsafe {
            center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &callback)
        };
        // The notification center owns the copied block but removal requires
        // this token. Both are process-lifetime application observers.
        let _ = Retained::into_raw(observer);
    }
}

#[cfg(windows)]
pub fn start(resumed: Arc<dyn EventSink>) {
    use windows_sys::Win32::{System::Power::*, UI::WindowsAndMessaging::*};
    unsafe extern "system" fn callback(
        context: *const std::ffi::c_void,
        event: u32,
        _setting: *const std::ffi::c_void,
    ) -> u32 {
        if matches!(event, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) {
            let sink = unsafe { &*(context.cast::<Arc<dyn EventSink>>()) };
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sink.send_json(&())));
        }
        0
    }
    let context = Box::into_raw(Box::new(resumed));
    let mut parameters = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(callback),
        Context: context.cast(),
    };
    let mut registration = std::ptr::null_mut();
    let result = unsafe {
        PowerRegisterSuspendResumeNotification(
            DEVICE_NOTIFY_CALLBACK,
            (&mut parameters as *mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS).cast(),
            &mut registration,
        )
    };
    if result != 0 {
        unsafe {
            drop(Box::from_raw(context));
        }
        eprintln!("muxflow: power notification subscription failed ({result})");
    }
    // Successful registration owns this process-lifetime callback context.
}
