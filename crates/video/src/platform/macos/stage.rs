//! The macOS stage: a layer-backed `NSView` subview showing decoded BGRA
//! frames, with mouse + keyboard input.
//!
//! Rendering is `CALayer.contents = CVPixelBuffer`: CoreAnimation owns the
//! scaling (`kCAGravityResizeAspect`), so there is no shader pipeline to
//! maintain. Frames are presented on the main queue (dispatch); decode runs
//! on the session thread. Input events fire the registered callbacks from
//! the main thread.

use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, DefinedClass, MainThreadOnly};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSEvent, NSEventModifierFlags, NSView};
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::{kCAGravityResizeAspect, CALayer};

use crate::codec::Frame;
use crate::source::FrameSource;
use crate::view::{Fit, Key, KeyEvent, Modifiers, NativeWindow, PointerEvent, VideoView};

type Result<T> = std::result::Result<T, String>;

/// Callbacks the event handlers invoke.
#[derive(Default)]
struct Ivars {
    pointer: Mutex<Option<crate::view::PointerCb>>,
    key: Mutex<Option<crate::view::KeyCb>>,
}

define_class!(
    // SAFETY: NSView allows subclassing; we only override event methods and
    // never retain the view past its lifetime.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct StageView;

    impl StageView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn view_did_move_to_window(&self) {
            self.claim_focus();
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &NSEvent) {
            self.claim_focus();
            let (u, v) = self.event_uv(event);
            self.fire_pointer(PointerEvent::Down(u, v));
        }

        #[unsafe(method(mouseDragged:))]
        unsafe fn mouse_dragged(&self, event: &NSEvent) {
            let (u, v) = self.event_uv(event);
            self.fire_pointer(PointerEvent::Move(u, v));
        }

        #[unsafe(method(mouseUp:))]
        unsafe fn mouse_up(&self, event: &NSEvent) {
            let (u, v) = self.event_uv(event);
            self.fire_pointer(PointerEvent::Up(u, v));
        }

        #[unsafe(method(rightMouseDown:))]
        unsafe fn right_mouse_down(&self, _event: &NSEvent) {
            self.claim_focus();
            self.fire_pointer(PointerEvent::Secondary);
        }

        #[unsafe(method(scrollWheel:))]
        unsafe fn scroll_wheel(&self, event: &NSEvent) {
            self.claim_focus();
            let dy = event.scrollingDeltaY(); // scroll up is negative
            let dx = event.scrollingDeltaX();
            self.fire_pointer(PointerEvent::Wheel(dx as f32, -dy as f32));
        }

        #[unsafe(method(performKeyEquivalent:))]
        unsafe fn perform_key_equivalent(&self, event: &NSEvent) -> objc2::runtime::Bool {
            // Route Cmd+C/V/X/A/Z to the mirrored device while letting app
            // menu shortcuts (Cmd+,, Cmd+Q) continue to the menu bar.
            let flags = event.modifierFlags();
            if flags.contains(NSEventModifierFlags::Command)
                && !flags.contains(NSEventModifierFlags::Option)
            {
                if let Some(chars) = event.charactersIgnoringModifiers() {
                    if let Some(c) = chars.to_string().chars().next() {
                        if matches!(c.to_ascii_lowercase(), 'c' | 'v' | 'x' | 'a' | 'z') {
                            self.fire_key(event, true);
                            return objc2::runtime::Bool::YES;
                        }
                    }
                }
            }
            unsafe { msg_send![super(self), performKeyEquivalent: event] }
        }

        #[unsafe(method(keyDown:))]
        unsafe fn key_down(&self, event: &NSEvent) {
            // Handled directly: calling `super.keyDown:` reaches NSResponder's
            // default implementation, which triggers `NSBeep()` on every press.
            self.fire_key(event, true);
        }

        #[unsafe(method(keyUp:))]
        unsafe fn key_up(&self, event: &NSEvent) {
            self.fire_key(event, false);
        }
    }
);

impl StageView {
    /// Makes this stage the window's first responder so key events reach it.
    fn claim_focus(&self) {
        if let Some(win) = self.window() {
            let _ = win.makeFirstResponder(Some(self));
        }
    }

    /// The event position as picture fractions (0..1, top-left origin).
    fn event_uv(&self, event: &NSEvent) -> (f32, f32) {
        let p: NSPoint = self.convertPoint_fromView(event.locationInWindow(), None);
        let b = self.bounds();
        let (w, h) = (b.size.width.max(1.0), b.size.height.max(1.0));
        let u = (p.x / w) as f32;
        let v = 1.0 - (p.y / h) as f32;
        (u.clamp(0.0, 1.0), v.clamp(0.0, 1.0))
    }

    fn fire_pointer(&self, ev: PointerEvent) {
        if let Ok(guard) = self.ivars().pointer.lock() {
            if let Some(cb) = guard.as_ref() {
                cb(ev);
            }
        }
    }

    fn fire_key(&self, event: &NSEvent, down: bool) {
        let flags = event.modifierFlags();
        let mods = Modifiers {
            shift: flags.contains(NSEventModifierFlags::Shift),
            ctrl: flags.contains(NSEventModifierFlags::Control),
            alt: flags.contains(NSEventModifierFlags::Option),
            meta: flags.contains(NSEventModifierFlags::Command),
        };
        let Some(key) = map_key(event, mods) else {
            return;
        };
        if let Ok(guard) = self.ivars().key.lock() {
            if let Some(cb) = guard.as_ref() {
                cb(KeyEvent { key, mods, down });
            }
        }
    }
}

/// Maps a macOS key event to the platform-independent [`Key`].
fn map_key(event: &NSEvent, mods: Modifiers) -> Option<Key> {
    let code = event.keyCode();
    let key = match code {
        36 | 76 => Key::Enter,
        51 => Key::Backspace,
        48 => Key::Tab,
        53 => Key::Escape,
        117 => Key::Delete,
        115 => Key::Home,
        119 => Key::End,
        116 => Key::PageUp,
        121 => Key::PageDown,
        123 => Key::Left,
        124 => Key::Right,
        125 => Key::Up,
        126 => Key::Down,
        _ => {
            // With Ctrl/Option/Command held, `characters()` yields ASCII
            // control bytes or dead-key glyphs; ignore modifiers there so
            // shortcuts like Ctrl+C / Cmd+V still report `'c'` / `'v'`.
            let chars = if mods.ctrl || mods.alt || mods.meta {
                event.charactersIgnoringModifiers()
            } else {
                event.characters()
            }?;
            let c = chars.to_string().chars().next()?;
            if c.is_control() {
                return None;
            }
            Key::Char(c)
        }
    };
    Some(key)
}

/// State shared between the decode thread and the main thread.
struct Shared {
    /// The layer the frames go to (only touched on the main thread; the
    /// CALayer type is not marked Send, so the handle travels in a wrapper).
    layer: SendSafe<Retained<CALayer>>,
    /// Where presented pictures go for screenshots (None unless asked).
    tap: Mutex<Option<std::sync::Arc<crate::tap::FrameTap>>>,
    /// The most recent decoded frame, swapped in by the decode thread.
    current: Mutex<Option<SendSafe<CFRetained<CVPixelBuffer>>>>,
    stop: AtomicBool,
}

/// A handle that only crosses to the main queue.
struct SendSafe<T>(T);
unsafe impl<T> Send for SendSafe<T> {}
unsafe impl<T> Sync for SendSafe<T> {}

/// One video stage bound to a native NSView.
pub struct MacStage {
    /// The view is MainThreadOnly; every use below is on the main thread.
    view: Retained<StageView>,
    /// The window's content view — bounds give the height used to flip the
    /// Slint top-left coordinates into AppKit's bottom-left ones.
    parent: Retained<NSView>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

// SAFETY: the render thread never touches `view`; it only locks `current`
// and hands frames to the layer via the main queue.
unsafe impl Send for MacStage {}

impl MacStage {
    /// Creates the stage inside `parent`, leaving the insets free (the
    /// mirror window's sidebar on the right and navigation row at the
    /// bottom). The autoresizing mask keeps those margins fixed, so the
    /// view follows every window resize without any Rust code.
    pub(crate) fn new(parent: NativeWindow, insets: crate::view::StageInsets) -> Result<Self> {
        let mtm = objc2::MainThreadMarker::new().ok_or("stage: not on the main thread")?;
        // SAFETY: the pointer comes from winit's NSView on the main thread.
        let parent_view = unsafe { parent_nsview(parent)? };
        let bounds = parent_view.bounds();
        // AppKit's origin is bottom-left: the stage starts at the bottom
        // inset and stops short of the right inset.
        let frame = NSRect::new(
            NSPoint::new(insets.left, insets.bottom),
            NSSize::new(
                (bounds.size.width - insets.right - insets.left).max(0.0),
                (bounds.size.height - insets.bottom).max(0.0),
            ),
        );
        let this = StageView::alloc(mtm).set_ivars(Ivars::default());
        // SAFETY: the designated initializer, called once with a valid frame.
        let view: Option<Retained<StageView>> =
            unsafe { msg_send![super(this), initWithFrame: frame] };
        let view = view.ok_or("stage: init failed")?;
        parent_view.addSubview(&view);
        // Create the backing layer explicitly: `wantsLayer` alone leaves
        // `layer()` nil until AppKit realizes the view, which needs a run
        // loop pass we don't control here.
        let layer = CALayer::new();
        view.setLayer(Some(&layer));
        view.setWantsLayer(true);
        layer.setContentsGravity(unsafe { kCAGravityResizeAspect });
        // Grow with the parent; the bottom inset stays fixed (the toolbar).
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        view.claim_focus();
        Ok(Self {
            view,
            parent: parent_view,
            shared: Arc::new(Shared {
                layer: SendSafe(layer),
                tap: Mutex::new(None),
                current: Mutex::new(None),
                stop: AtomicBool::new(false),
            }),
            thread: None,
        })
    }
}

/// Retains the winit-provided NSView pointer.
///
/// SAFETY: the pointer is a live NSView on the main thread; the retain is
/// released when the stage drops (the view leaves the hierarchy with it).
unsafe fn parent_nsview(parent: NativeWindow) -> Result<Retained<NSView>> {
    let ptr = parent.0 as *mut NSView;
    if ptr.is_null() {
        return Err("stage: null parent window".into());
    }
    Retained::retain(ptr).ok_or("stage: parent view could not be retained".into())
}

impl VideoView for MacStage {
    fn start(&mut self, source: Box<dyn FrameSource>) {
        let shared = self.shared.clone();
        self.thread = Some(
            std::thread::Builder::new()
                .name("video-decode".into())
                .spawn(move || render_loop(source, shared))
                .expect("spawn video thread"),
        );
    }

    fn stop(&mut self) {
        self.shared.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    fn set_bounds(&mut self, x: i32, y: i32, w: u32, h: u32, visible: bool) {
        if objc2::MainThreadMarker::new().is_none() {
            return;
        }
        // Slint measures from the top-left; AppKit from the bottom-left.
        let content_h = self.parent.bounds().size.height;
        let y_appkit = (content_h - y as f64 - h as f64).max(0.0);
        let frame = NSRect::new(
            NSPoint::new(x as f64, y_appkit),
            NSSize::new(w as f64, h as f64),
        );
        self.view.setFrame(frame);
        self.view.setHidden(!visible);
    }

    fn set_rotation(&mut self, _deg: u32) {
        // Rotations arrive as a new capture session in the stream; nothing to
        // do here in Phase 1.
    }

    fn set_fit(&mut self, _fit: Fit) {
        // The layer always letterboxes (resizeAspect); Cover/Fill land later.
    }

    fn snapshot(&self, _timeout: Duration) -> Option<Frame> {
        let current = self.shared.current.lock().ok()?;
        let SendSafe(pb) = current.as_ref()?;
        Some(bgra_copy(pb))
    }

    fn on_pointer(&mut self, cb: crate::view::PointerCb) {
        *self.view.ivars().pointer.lock().unwrap() = Some(cb);
    }

    fn on_key(&mut self, cb: crate::view::KeyCb) {
        *self.view.ivars().key.lock().unwrap() = Some(cb);
    }

    fn focus(&self) {
        if objc2::MainThreadMarker::new().is_none() {
            return;
        }
        if let Some(win) = self.view.window() {
            win.makeKeyAndOrderFront(None);
            let _ = win.makeFirstResponder(Some(&self.view));
        }
    }

    fn set_frame_tap(&mut self, tap: std::sync::Arc<crate::tap::FrameTap>) {
        self.shared.tap.lock().unwrap().replace(tap);
    }

    fn frame_size(&self) -> Option<(u32, u32)> {
        let current = self.shared.current.lock().ok()?;
        let SendSafe(pb) = current.as_ref()?;
        Some((
            objc2_core_video::CVPixelBufferGetWidth(pb) as u32,
            objc2_core_video::CVPixelBufferGetHeight(pb) as u32,
        ))
    }
}

/// The decode + present loop: decode on this thread, present on the main
/// queue. Ends when the source ends or `stop` is set.
fn render_loop(mut source: Box<dyn FrameSource>, shared: Arc<Shared>) {
    let Ok(mut decoder) = crate::decoder::create_decoder(source.codec()) else {
        log::error!("video: no decoder for this codec");
        return;
    };
    loop {
        if shared.stop.load(Relaxed) {
            return;
        }
        let Some(encoded) = source.next_frame(Duration::from_secs(1)) else {
            if source.is_live() {
                continue; // nothing yet: the session is waiting, not over
            }
            return; // source end
        };
        let frames = decoder.push(&encoded);
        for frame in frames {
            // One relaxed check per frame when auto-screenshots are off.
            if let Some(tap) = shared.tap.lock().ok().and_then(|t| t.clone()) {
                tap.publish(&frame);
            }
            // Wrap the BGRA bytes for CoreAnimation and present on the main queue.
            let Some(pb) = pixel_buffer_from_frame(&frame) else {
                continue;
            };
            {
                let Ok(mut current) = shared.current.lock() else {
                    return;
                };
                *current = Some(SendSafe(pb.clone()));
            }
            // The handles cross to the main queue as addresses and are
            // re-wrapped there (the closure must be Send).
            let raw = CFRetained::into_raw(pb).as_ptr() as usize;
            let layer_addr = Retained::into_raw(shared.layer.0.clone()) as usize;
            dispatch2::DispatchQueue::main().exec_async(move || {
                // SAFETY: both addresses carry the +1 counts handed over above.
                // The layer retains the buffer for as long as it displays it; a
                // CF object is layout-compatible with AnyObject for `contents`.
                let Some(layer): Option<Retained<CALayer>> =
                    (unsafe { Retained::from_raw(layer_addr as *mut CALayer) })
                else {
                    return;
                };
                let pb: CFRetained<CVPixelBuffer> = unsafe {
                    CFRetained::from_raw(NonNull::new_unchecked(raw as *mut CVPixelBuffer))
                };
                let any: &AnyObject =
                    unsafe { &*(&*pb as *const CVPixelBuffer as *const AnyObject) };
                unsafe { layer.setContents(Some(any)) };
            });
        }
    }
}

/// Creates an IOSurface-backed pixel buffer holding the frame's BGRA bytes.
///
/// `CALayer.contents` only displays IOSurface-backed buffers — a
/// `CVPixelBufferCreateWithBytes` (malloc) buffer is silently ignored.
fn pixel_buffer_from_frame(frame: &Frame) -> Option<CFRetained<CVPixelBuffer>> {
    if frame.width == 0 || frame.height == 0 || frame.bgra.is_empty() {
        return None;
    }
    // SAFETY: valid out pointer; the attributes dictionary is alive for the call.
    unsafe {
        // The IOSurface attribute's value is an (empty) dictionary; its mere
        // presence asks CoreVideo for an IOSurface-backed buffer.
        let inner = objc2_core_foundation::CFDictionary::<
            objc2_core_foundation::CFString,
            objc2_core_foundation::CFString,
        >::from_slices(&[], &[]);
        let attrs = objc2_core_foundation::CFDictionary::from_slices(
            &[objc2_core_video::kCVPixelBufferIOSurfacePropertiesKey],
            &[&*inner],
        );
        let attrs = objc2_core_foundation::CFRetained::cast_unchecked::<
            objc2_core_foundation::CFDictionary,
        >(attrs);
        let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
        let st = objc2_core_video::CVPixelBufferCreate(
            None,
            frame.width as usize,
            frame.height as usize,
            0x42475241, // 'BGRA'
            Some(&*attrs),
            NonNull::from(&mut out),
        );
        if st != 0 {
            return None;
        }
        let pb = CFRetained::from_raw(NonNull::new_unchecked(out));
        let stride = objc2_core_video::CVPixelBufferGetBytesPerRow(&pb) as usize;
        let st = objc2_core_video::CVPixelBufferLockBaseAddress(
            &pb,
            objc2_core_video::CVPixelBufferLockFlags::empty(),
        );
        if st != 0 {
            return None;
        }
        let base = objc2_core_video::CVPixelBufferGetBaseAddress(&pb) as *mut u8;
        let row_bytes = frame.width as usize * 4;
        for (row, src) in frame.bgra.chunks_exact(row_bytes).enumerate() {
            let dst = base.add(row * stride);
            std::ptr::copy_nonoverlapping(src.as_ptr(), dst, row_bytes);
        }
        objc2_core_video::CVPixelBufferUnlockBaseAddress(
            &pb,
            objc2_core_video::CVPixelBufferLockFlags::empty(),
        );
        Some(pb)
    }
}

/// Copies a BGRA pixel buffer into a `Frame`.
fn bgra_copy(pb: &CFRetained<CVPixelBuffer>) -> Frame {
    // SAFETY: the buffer is locked for the duration of the copy.
    unsafe {
        let w = objc2_core_video::CVPixelBufferGetWidth(pb) as u32;
        let h = objc2_core_video::CVPixelBufferGetHeight(pb) as u32;
        let stride = objc2_core_video::CVPixelBufferGetBytesPerRow(pb) as usize;
        let mut frame = Frame {
            bgra: Vec::with_capacity(w as usize * h as usize * 4),
            width: w,
            height: h,
        };
        let st = objc2_core_video::CVPixelBufferLockBaseAddress(
            pb,
            objc2_core_video::CVPixelBufferLockFlags::empty(),
        );
        if st != 0 {
            return frame;
        }
        let base = objc2_core_video::CVPixelBufferGetBaseAddress(pb) as *const u8;
        if !base.is_null() {
            for row in 0..h as usize {
                let src = base.add(row * stride);
                frame
                    .bgra
                    .extend_from_slice(std::slice::from_raw_parts(src, w as usize * 4));
            }
        }
        objc2_core_video::CVPixelBufferUnlockBaseAddress(
            pb,
            objc2_core_video::CVPixelBufferLockFlags::empty(),
        );
        frame
    }
}
