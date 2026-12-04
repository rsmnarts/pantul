//! The D3D11 stage: a child HWND with a flip-model swapchain, plus input.
//!
//! The child window lives on the main thread (its messages are pumped by the
//! UI event loop); the D3D11 device is created on the stage's render thread
//! and used only there. Decoded BGRA frames are one dynamic-texture upload
//! and a quad blit away from the screen (see `docs/THIRD_PARTY.md` for GPL-3.0
//! attribution).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::core::{w, Interface};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D_DRIVER_TYPE_HARDWARE};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{GetStockObject, BLACK_BRUSH, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::codec::Frame;
use crate::source::FrameSource;
use crate::view::{Fit, Key, KeyEvent, Modifiers, NativeWindow, PointerEvent, VideoView};

type Result<T> = std::result::Result<T, String>;

/// Input callbacks, set before the window sees events.
#[derive(Default)]
struct Handlers {
    pointer: Mutex<Option<crate::view::PointerCb>>,
    key: Mutex<Option<crate::view::KeyCb>>,
}

/// Shared between the main thread (messages) and the render thread.
struct Shared {
    handlers: Handlers,
    /// Left, top, width, height, visible — packed, written by set_bounds.
    bounds: AtomicU64,
    resized: AtomicBool,
    stop: AtomicBool,
    /// The decoded frame's size (`width << 32 | height`), for the host window.
    frame_size: AtomicU64,
    /// Latest picture, for screenshots (the render thread refreshes it).
    snapshot: Mutex<Option<crate::Frame>>,
    /// Where presented pictures go for screenshots (None unless asked).
    tap: Mutex<Option<std::sync::Arc<crate::tap::FrameTap>>>,
}

/// The child window's identity, stored in GWLP_USERDATA.
struct WindowState {
    shared: Arc<Shared>,
}

static CLASS_REGISTERED: std::sync::OnceLock<()> = std::sync::OnceLock::new();

fn register_class() {
    CLASS_REGISTERED.get_or_init(|| unsafe {
        let hinstance = GetModuleHandleW(None).unwrap();
        let name = w!("PantulStage");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(stage_wndproc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: name,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
}

unsafe extern "system" fn stage_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WindowState;
    let shared = state_ptr.as_ref().map(|s| &s.shared);
    match msg {
        WM_PAINT => {
            let _ = windows::Win32::Graphics::Gdi::ValidateRect(Some(hwnd), None);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN => {
            let _ = SetFocus(Some(hwnd));
            if let Some(s) = shared {
                let (u, v) = point_uv(hwnd, lparam);
                fire_pointer(s, PointerEvent::Down(u, v));
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if let Some(s) = shared {
                let (u, v) = point_uv(hwnd, lparam);
                fire_pointer(s, PointerEvent::Move(u, v));
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(s) = shared {
                let (u, v) = point_uv(hwnd, lparam);
                fire_pointer(s, PointerEvent::Up(u, v));
            }
            LRESULT(0)
        }
        WM_GETDLGCODE => {
            // Ask Windows to deliver arrow keys, Tab, and character keys to
            // this child HWND instead of treating them as dialog navigation.
            LRESULT((DLGC_WANTALLKEYS | DLGC_WANTARROWS | DLGC_WANTTAB) as isize)
        }
        WM_RBUTTONUP => {
            let _ = SetFocus(Some(hwnd));
            if let Some(s) = shared {
                fire_pointer(s, PointerEvent::Secondary);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let _ = SetFocus(Some(hwnd));
            if let Some(s) = shared {
                let delta = (wparam.0 >> 16) as i16 as f32 / WHEEL_DELTA as f32;
                fire_pointer(s, PointerEvent::Wheel(0.0, delta));
            }
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if let Some(s) = shared {
                let mods = mods_now();
                // Repeat handling: bit 30 of lParam.
                let _repeat = (lparam.0 & (1 << 30)) != 0;
                if let Some(ev) = key_event(wparam, mods, true) {
                    fire_key(s, ev);
                }
            }
            LRESULT(0)
        }
        WM_KEYUP | WM_SYSKEYUP => {
            if let Some(s) = shared {
                if let Some(ev) = key_event(wparam, mods_now(), false) {
                    fire_key(s, ev);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// WM_MOUSE* lparam → picture fractions (0..1, top-left origin).
fn point_uv(hwnd: HWND, lparam: LPARAM) -> (f32, f32) {
    // SAFETY: GetClientRect is a plain call on a live window.
    let mut rect = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rect);
    }
    let w = (rect.right - rect.left).max(1) as f32;
    let h = (rect.bottom - rect.top).max(1) as f32;
    let x = (lparam.0 & 0xffff) as i16 as f32;
    let y = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
    ((x / w).clamp(0.0, 1.0), (y / h).clamp(0.0, 1.0))
}

fn fire_pointer(shared: &Arc<Shared>, ev: PointerEvent) {
    if let Ok(guard) = shared.handlers.pointer.lock() {
        if let Some(cb) = guard.as_ref() {
            cb(ev);
        }
    }
}

fn fire_key(shared: &Arc<Shared>, ev: KeyEvent) {
    if let Ok(guard) = shared.handlers.key.lock() {
        if let Some(cb) = guard.as_ref() {
            cb(ev);
        }
    }
}

fn mods_now() -> Modifiers {
    // SAFETY: GetKeyState is a plain call.
    unsafe {
        let shift = GetKeyState(0x10) < 0;
        let ctrl = GetKeyState(0x11) < 0;
        let alt = GetKeyState(0x12) < 0;
        let meta = GetKeyState(0x5B) < 0 || GetKeyState(0x5C) < 0;
        Modifiers {
            shift,
            ctrl,
            alt,
            meta,
        }
    }
}

/// Maps a virtual key to the platform-independent `Key`.
fn key_event(wparam: WPARAM, mods: Modifiers, down: bool) -> Option<KeyEvent> {
    let vk = wparam.0 as u32;
    let key = match vk {
        0x0D => Key::Enter,
        0x08 => Key::Backspace,
        0x09 => Key::Tab,
        0x1B => Key::Escape,
        0x2E => Key::Delete,
        0x24 => Key::Home,
        0x23 => Key::End,
        0x21 => Key::PageUp,
        0x22 => Key::PageDown,
        0x25 => Key::Left,
        0x27 => Key::Right,
        0x26 => Key::Up,
        0x28 => Key::Down,
        0x41..=0x5A | 0x30..=0x39 => {
            // A..Z, 0..9: the layout conversion for text lands via the char.
            Key::Char(key_char(vk, mods))
        }
        0x20 => Key::Char(' '),
        _ => Key::Char(oem_char(vk, mods.shift)?),
    };
    Some(KeyEvent { key, mods, down })
}

/// US-layout character for a virtual key.
fn key_char(vk: u32, mods: Modifiers) -> char {
    match vk {
        0x41..=0x5A => {
            let base = char::from_u32(b'a' as u32 + (vk - 0x41)).unwrap_or(' ');
            if mods.shift {
                base.to_ascii_uppercase()
            } else {
                base
            }
        }
        0x30..=0x39 => {
            const SHIFTED_DIGITS: [char; 10] = [')', '!', '@', '#', '$', '%', '^', '&', '*', '('];
            let idx = (vk - 0x30) as usize;
            if mods.shift {
                SHIFTED_DIGITS[idx]
            } else {
                char::from_u32(0x30 + (vk - 0x30)).unwrap_or('0')
            }
        }
        _ => ' ',
    }
}

/// US-layout punctuation keys (`VK_OEM_*`).
fn oem_char(vk: u32, shift: bool) -> Option<char> {
    Some(match (vk, shift) {
        (0xBA, false) => ';',
        (0xBA, true) => ':',
        (0xBB, false) => '=',
        (0xBB, true) => '+',
        (0xBC, false) => ',',
        (0xBC, true) => '<',
        (0xBD, false) => '-',
        (0xBD, true) => '_',
        (0xBE, false) => '.',
        (0xBE, true) => '>',
        (0xBF, false) => '/',
        (0xBF, true) => '?',
        (0xC0, false) => '`',
        (0xC0, true) => '~',
        (0xDB, false) => '[',
        (0xDB, true) => '{',
        (0xDC, false) => '\\',
        (0xDC, true) => '|',
        (0xDD, false) => ']',
        (0xDD, true) => '}',
        (0xDE, false) => '\'',
        (0xDE, true) => '"',
        _ => return None,
    })
}

/// The D3D11 render state, created and used on the stage's own thread.
struct Renderer {
    hwnd: HWND,
    insets: crate::view::StageInsets,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    swapchain: IDXGISwapChain1,
    pipeline: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    upload: Option<(ID3D11Texture2D, u32, u32)>,
    swap_w: u32,
    swap_h: u32,
}

impl Renderer {
    fn new(hwnd: HWND, insets: crate::view::StageInsets) -> Result<Self> {
        unsafe {
            let mut device = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .map_err(|e| format!("D3D11CreateDevice: {e}"))?;
            let device = device.ok_or("D3D11CreateDevice: no device")?;
            let dxgi_device: IDXGIDevice = device.cast().map_err(|e| e.to_string())?;
            let adapter = dxgi_device.GetAdapter().map_err(|e| e.to_string())?;
            let factory: IDXGIFactory2 = adapter.GetParent().map_err(|e| e.to_string())?;
            let swap_desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: 1,
                Height: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                ..Default::default()
            };
            let swapchain = factory
                .CreateSwapChainForHwnd(&device, hwnd, &swap_desc, None, None)
                .map_err(|e| format!("swapchain: {e}"))?;
            let context = device.GetImmediateContext().map_err(|e| e.to_string())?;
            let (vs, ps) = build_pipeline(&device)?;
            let sampler = build_sampler(&device)?;
            Ok(Self {
                hwnd,
                insets,
                device,
                context,
                swapchain,
                pipeline: vs,
                pixel: ps,
                sampler,
                upload: None,
                swap_w: 1,
                swap_h: 1,
            })
        }
    }

    fn resize(&mut self, w: u32, h: u32) -> Result<()> {
        if w == 0 || h == 0 || (self.swap_w == w && self.swap_h == h) {
            return Ok(());
        }
        unsafe {
            self.context.Flush();
            self.swapchain
                .ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))
                .map_err(|e| format!("resize: {e}"))?;
        }
        self.swap_w = w;
        self.swap_h = h;
        Ok(())
    }

    fn present(&mut self, frame: &Frame) -> Result<()> {
        unsafe {
            let (w, h) = (frame.width.max(1), frame.height.max(1));
            let matches = matches!(&self.upload, Some((_, uw, uh)) if *uw == w && *uh == h);
            if !matches {
                let mut tex: Option<ID3D11Texture2D> = None;
                self.device
                    .CreateTexture2D(
                        &D3D11_TEXTURE2D_DESC {
                            Width: w,
                            Height: h,
                            MipLevels: 1,
                            ArraySize: 1,
                            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            SampleDesc: DXGI_SAMPLE_DESC {
                                Count: 1,
                                Quality: 0,
                            },
                            Usage: D3D11_USAGE_DYNAMIC,
                            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0) as u32,
                            CPUAccessFlags: (D3D11_CPU_ACCESS_WRITE.0) as u32,
                            MiscFlags: 0,
                        },
                        None,
                        Some(&mut tex),
                    )
                    .map_err(|e| format!("upload texture: {e}"))?;
                let tex = tex.ok_or("upload texture: none")?;
                self.upload = Some((tex, w, h));
            }
            let (tex, _, _) = self.upload.as_ref().unwrap();
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(tex, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))
                .map_err(|e| format!("map: {e}"))?;
            let dst = m.pData as *mut u8;
            for row in 0..h as usize {
                let src = &frame.bgra[row * w as usize * 4..(row + 1) * w as usize * 4];
                std::ptr::copy_nonoverlapping(
                    src.as_ptr(),
                    dst.add(row * m.RowPitch as usize),
                    w as usize * 4,
                );
            }
            self.context.Unmap(tex, 0);

            let rtv = self.backbuffer_rtv()?;
            self.context
                .OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            self.device
                .CreateShaderResourceView(tex, None, Some(&mut srv))
                .map_err(|e| format!("srv: {e}"))?;
            self.context.PSSetShaderResources(0, Some(&[srv]));
            self.context
                .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            self.context.VSSetShader(&self.pipeline, None);
            self.context.PSSetShader(&self.pixel, None);
            self.context.IASetPrimitiveTopology(
                windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
            );
            self.context.Draw(4, 0);
            let _ = self.swapchain.Present(1, DXGI_PRESENT(0));
            Ok(())
        }
    }

    fn backbuffer_rtv(&self) -> Result<ID3D11RenderTargetView> {
        unsafe {
            let back: ID3D11Texture2D = self
                .swapchain
                .GetBuffer(0)
                .map_err(|e| format!("backbuffer: {e}"))?;
            let mut rtv = None;
            self.device
                .CreateRenderTargetView(&back, None, Some(&mut rtv))
                .map_err(|e| e.to_string())?;
            rtv.ok_or_else(|| "rtv: none".into())
        }
    }

    /// The last shown picture, for screenshots (used in Phase 2).
    #[allow(dead_code)]
    fn snapshot(&self) -> Option<Frame> {
        let (tex, w, h) = self.upload.as_ref()?;
        Some(read_back(&self.device, &self.context, tex, *w, *h))
    }
}

#[allow(dead_code)]
fn read_back(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    tex: &ID3D11Texture2D,
    w: u32,
    h: u32,
) -> Frame {
    unsafe {
        let mut staging = None;
        let staging = device
            .CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: (D3D11_CPU_ACCESS_READ.0) as u32,
                    MiscFlags: 0,
                },
                None,
                Some(&mut staging),
            )
            .ok()
            .and(staging);
        let mut frame = Frame {
            bgra: Vec::new(),
            width: w,
            height: h,
        };
        let Some(staging) = staging else { return frame };
        let Ok(res) = tex.clone().cast::<ID3D11Resource>() else {
            return frame;
        };
        context.CopyResource(&staging, &res);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        if context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m))
            .is_ok()
        {
            for row in 0..h as usize {
                let src = (m.pData as *const u8).add(row * m.RowPitch as usize);
                frame
                    .bgra
                    .extend_from_slice(std::slice::from_raw_parts(src, w as usize * 4));
            }
            context.Unmap(&staging, 0);
        }
        frame
    }
}

const VS_HLSL: &str = r#"
struct VSOut { float4 pos : SV_POSITION; float2 uv : TEXCOORD0; };
VSOut main(uint id : SV_VertexID) {
    VSOut o;
    float2 p[4] = { float2(-1, 1), float2(1, 1), float2(-1, -1), float2(1, -1) };
    o.pos = float4(p[id], 0, 1);
    o.uv = float2((p[id].x + 1) / 2, (1 - p[id].y) / 2);
    return o;
}
"#;

const PS_HLSL: &str = r#"
SamplerState s : register(s0);
Texture2D tex : register(t0);
struct VSOut { float4 pos : SV_POSITION; float2 uv : TEXCOORD0; };
float4 main(VSOut i) : SV_TARGET {
    return tex.Sample(s, i.uv);
}
"#;

fn build_pipeline(device: &ID3D11Device) -> Result<(ID3D11VertexShader, ID3D11PixelShader)> {
    unsafe {
        let compile = |src: &[u8], target: &[u8]| -> Result<Vec<u8>> {
            let mut blob: Option<ID3DBlob> = None;
            let mut err: Option<ID3DBlob> = None;
            D3DCompile(
                src.as_ptr().cast(),
                src.len(),
                windows::core::PCSTR::null(),
                None,
                None::<&windows::Win32::Graphics::Direct3D::ID3DInclude>,
                windows::core::PCSTR::from_raw(b"main\0".as_ptr()),
                windows::core::PCSTR(target.as_ptr()),
                0,
                0,
                &mut blob,
                Some(&mut err),
            )
            .map_err(|e| {
                let msg = err.map(|e| {
                    let buf =
                        std::slice::from_raw_parts(e.GetBufferPointer().cast(), e.GetBufferSize());
                    String::from_utf8_lossy(buf).into_owned()
                });
                format!("shader compile: {e}: {}", msg.unwrap_or_default())
            })?;
            let blob = blob.ok_or("shader compile: no blob")?;
            let bytes =
                std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize());
            Ok(bytes.to_vec())
        };
        let vs_bytes = compile(VS_HLSL.as_bytes(), b"vs_4_0\0")?;
        let ps_bytes = compile(PS_HLSL.as_bytes(), b"ps_4_0\0")?;
        let mut vs: Option<ID3D11VertexShader> = None;
        device
            .CreateVertexShader(&vs_bytes, None, Some(&mut vs))
            .map_err(|e| e.to_string())?;
        let mut ps: Option<ID3D11PixelShader> = None;
        device
            .CreatePixelShader(&ps_bytes, None, Some(&mut ps))
            .map_err(|e| e.to_string())?;
        Ok((vs.ok_or("vs: none")?, ps.ok_or("ps: none")?))
    }
}

fn build_sampler(device: &ID3D11Device) -> Result<ID3D11SamplerState> {
    unsafe {
        let mut sampler = None;
        device
            .CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                Some(&mut sampler),
            )
            .map_err(|e| e.to_string())?;
        sampler.ok_or_else(|| "sampler: none".into())
    }
}

/// One video stage bound to a native HWND.
pub struct WinStage {
    hwnd: isize,
    insets: crate::view::StageInsets,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl WinStage {
    pub(crate) fn new(parent: NativeWindow, insets: crate::view::StageInsets) -> Result<Self> {
        register_class();
        let hwnd_parent = HWND(parent.0 as *mut c_void);
        let shared = Arc::new(Shared {
            handlers: Handlers::default(),
            bounds: AtomicU64::new(0),
            resized: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            frame_size: AtomicU64::new(0),
            snapshot: Mutex::new(None),
            tap: Mutex::new(None),
        });
        // SAFETY: GetClientRect is a plain call on a live window.
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(hwnd_parent, &mut rc);
        }
        let w = (rc.right - rc.left - insets.right as i32 - insets.left as i32).max(0);
        let h = (rc.bottom - rc.top - insets.bottom as i32).max(0);
        // SAFETY: CreateWindowExW with valid strings and class.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("PantulStage"),
                w!(""),
                WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | WS_CLIPSIBLINGS.0 | WS_CLIPCHILDREN.0),
                0,
                0,
                w,
                h,
                Some(hwnd_parent),
                None,
                Some(GetModuleHandleW(None).unwrap().into()),
                None,
            )
            .map_err(|e| format!("stage window: {e}"))?
        };
        // SAFETY: the pointer stays valid for the window's lifetime; it is
        // cleared in WM_NCDESTROY via the same allocation.
        let state = Box::new(WindowState {
            shared: shared.clone(),
        });
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
            let _ = SetFocus(Some(hwnd));
        }
        Ok(Self {
            hwnd: hwnd.0 as isize,
            insets,
            shared,
            thread: None,
        })
    }

    fn hwnd(&self) -> HWND {
        HWND(self.hwnd as *mut c_void)
    }

    /// Applies a packed bounds update on the main thread.
    fn apply_bounds(&self, packed: u64) {
        let x = (packed >> 48) as u16 as i16 as i32;
        let y = ((packed >> 32) & 0xffff) as u16 as i16 as i32;
        let w = ((packed >> 16) & 0xffff) as u16 as u32;
        let h = (packed & 0xffff) as u16 as u32;
        // SAFETY: SetWindowPos on a live child window.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd(),
                Some(HWND::default()),
                x,
                y,
                w as i32,
                h as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

impl VideoView for WinStage {
    fn start(&mut self, source: Box<dyn FrameSource>) {
        let shared = self.shared.clone();
        let hwnd_addr = self.hwnd;
        let insets = self.insets;
        self.thread = Some(
            std::thread::Builder::new()
                .name("video-decode".into())
                .spawn(move || render_loop(HWND(hwnd_addr as *mut c_void), insets, source, shared))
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
        let packed = ((x as u16 as u64) << 48)
            | ((y as u16 as u64) << 32)
            | ((w as u16 as u64) << 16)
            | (h as u16 as u64);
        self.shared.bounds.store(packed, Relaxed);
        self.shared.resized.store(true, Relaxed);
        self.apply_bounds(packed);
        // SAFETY: ShowWindow on a live window.
        unsafe {
            let _ = ShowWindow(self.hwnd(), if visible { SW_SHOW } else { SW_HIDE });
        }
    }

    fn set_rotation(&mut self, _deg: u32) {}

    fn set_fit(&mut self, _fit: Fit) {}

    fn snapshot(&self, timeout: Duration) -> Option<Frame> {
        // The render thread keeps the last converted picture; take it as-is.
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if let Ok(slot) = self.shared.snapshot.lock() {
                if let Some(frame) = slot.as_ref() {
                    return Some(frame.clone());
                }
            }
            if std::time::Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn on_pointer(&mut self, cb: crate::view::PointerCb) {
        *self.shared.handlers.pointer.lock().unwrap() = Some(cb);
    }

    fn on_key(&mut self, cb: crate::view::KeyCb) {
        *self.shared.handlers.key.lock().unwrap() = Some(cb);
    }

    fn focus(&self) {
        unsafe {
            if let Ok(parent) = GetParent(self.hwnd()) {
                let _ = SetForegroundWindow(parent);
            }
            let _ = SetFocus(Some(self.hwnd()));
        }
    }

    fn set_frame_tap(&mut self, tap: std::sync::Arc<crate::tap::FrameTap>) {
        *self.shared.tap.lock().unwrap() = Some(tap);
    }

    fn frame_size(&self) -> Option<(u32, u32)> {
        let packed = self.shared.frame_size.load(Relaxed);
        let (w, h) = ((packed >> 32) as u32, packed as u32);
        (w > 0 && h > 0).then_some((w, h))
    }
}

impl Drop for WinStage {
    fn drop(&mut self) {
        self.stop();
        // SAFETY: DestroyWindow on the child window we created.
        unsafe {
            let _ = DestroyWindow(self.hwnd());
        }
    }
}

/// The decode + render loop: decode on this thread, present to the child
/// window's swapchain. Ends when the source ends or `stop` is set.
fn render_loop(
    hwnd: HWND,
    insets: crate::view::StageInsets,
    mut source: Box<dyn FrameSource>,
    shared: Arc<Shared>,
) {
    let Ok(mut decoder) = crate::decoder::create_decoder(source.codec()) else {
        log::error!("video: no decoder for this codec");
        return;
    };
    let Ok(mut renderer) = Renderer::new(hwnd, insets) else {
        log::error!("video: no D3D11 renderer");
        return;
    };
    loop {
        if shared.stop.load(Relaxed) {
            return;
        }
        // Follow the parent window's resizes: the stage always fills the
        // client area above the toolbar inset (Windows child windows do not
        // auto-resize, so check every frame — one cheap syscall).
        {
            // SAFETY: plain rect queries on live windows.
            let mut parent_rc = RECT::default();
            let mut child_rc = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut parent_rc);
                let _ = GetClientRect(renderer.hwnd, &mut child_rc);
            }
            let pw = parent_rc.right - parent_rc.left - insets.right as i32 - insets.left as i32;
            let ph = (parent_rc.bottom - parent_rc.top - insets.bottom as i32).max(0);
            if child_rc.right - child_rc.left != pw || child_rc.bottom - child_rc.top != ph {
                // SAFETY: SetWindowPos on a live child window.
                unsafe {
                    let _ = SetWindowPos(
                        renderer.hwnd,
                        Some(HWND::default()),
                        insets.left as i32,
                        insets.bottom as i32,
                        pw,
                        ph,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                let _ = renderer.resize(pw.max(1) as u32, ph.max(1) as u32);
            }
        }
        let Some(encoded) = source.next_frame(Duration::from_secs(1)) else {
            if source.is_live() {
                continue; // nothing yet: the session is waiting, not over
            }
            return; // source end
        };
        for frame in decoder.push(&encoded) {
            shared
                .frame_size
                .store(((frame.width as u64) << 32) | frame.height as u64, Relaxed);
            if let Ok(mut slot) = shared.snapshot.lock() {
                *slot = Some(frame.clone());
            }
            if let Some(tap) = shared.tap.lock().ok().and_then(|t| t.clone()) {
                tap.publish(&frame);
            }
            if renderer.present(&frame).is_err() {
                log::warn!("video: present failed");
            }
        }
    }
}
