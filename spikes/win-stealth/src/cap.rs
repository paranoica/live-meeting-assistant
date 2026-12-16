use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, POINT, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter, IDXGIDevice, IDXGIFactory1,
    IDXGIOutput1, IDXGIResource,
};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{Interface, factory};

pub struct Shot {
    pub magenta: f64,
    pub black: f64,
    pub how: String,
}

fn device(
    adapter: Option<&IDXGIAdapter>,
    kind: D3D_DRIVER_TYPE,
) -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut dev = None;
    let mut ctx = None;
    unsafe {
        D3D11CreateDevice(
            adapter,
            kind,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut ctx),
        )?;
    }
    Ok((dev.unwrap(), ctx.unwrap()))
}

fn score(
    dev: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    tex: &ID3D11Texture2D,
    origin: (i32, i32),
    rect: RECT,
) -> Result<(f64, f64), String> {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        desc.MipLevels = 1;
        desc.ArraySize = 1;
        let mut staging = None;
        dev.CreateTexture2D(&desc, None, Some(&mut staging))
            .map_err(|e| format!("staging: {e}"))?;
        let staging = staging.unwrap();
        ctx.CopyResource(&staging, tex);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map)).map_err(|e| format!("map: {e}"))?;
        let (w, h) = (desc.Width as i32, desc.Height as i32);
        let x0 = (rect.left - origin.0).clamp(0, w);
        let x1 = (rect.right - origin.0).clamp(0, w);
        let y0 = (rect.top - origin.1).clamp(0, h);
        let y1 = (rect.bottom - origin.1).clamp(0, h);
        let base = map.pData as *const u8;
        let (mut m, mut k, mut n) = (0usize, 0usize, 0usize);
        for y in y0..y1 {
            let row = base.add(y as usize * map.RowPitch as usize);
            for x in x0..x1 {
                let p = std::slice::from_raw_parts(row.add(x as usize * 4), 4);
                n += 1;
                if p[2] > 200 && p[1] < 60 && p[0] > 200 {
                    m += 1;
                }
                if p[0] < 16 && p[1] < 16 && p[2] < 16 {
                    k += 1;
                }
            }
        }
        ctx.Unmap(&staging, 0);
        if n == 0 {
            return Err("window rect is outside the captured surface".into());
        }
        Ok((m as f64 / n as f64, k as f64 / n as f64))
    }
}

pub fn dda(rect: RECT) -> Result<Shot, String> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(|e| format!("factory: {e}"))?;
        let mut i = 0;
        let mut last = String::from("no adapter with an output");
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            i += 1;
            let Ok(output) = adapter.EnumOutputs(0) else {
                continue;
            };
            let name = String::from_utf16_lossy(
                &adapter.GetDesc1().map(|d| d.Description).unwrap_or([0; 128]),
            )
            .trim_end_matches('\0')
            .to_string();
            let out_desc = output.GetDesc().map_err(|e| format!("output desc: {e}"))?;
            let origin = (out_desc.DesktopCoordinates.left, out_desc.DesktopCoordinates.top);
            let output1: IDXGIOutput1 = output.cast().map_err(|e| format!("output1: {e}"))?;
            let adapter0: IDXGIAdapter = adapter.cast().map_err(|e| format!("adapter: {e}"))?;
            let (dev, ctx) = match device(Some(&adapter0), D3D_DRIVER_TYPE_UNKNOWN) {
                Ok(v) => v,
                Err(e) => {
                    last = format!("{name}: device: {e}");
                    continue;
                }
            };
            let dup = match output1.DuplicateOutput(&dev) {
                Ok(d) => d,
                Err(e) => {
                    last = format!("{name}: DuplicateOutput: {e}");
                    continue;
                }
            };
            for _ in 0..30 {
                let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut res: Option<IDXGIResource> = None;
                if dup.AcquireNextFrame(200, &mut info, &mut res).is_err() {
                    continue;
                }
                if info.LastPresentTime == 0 || res.is_none() {
                    let _ = dup.ReleaseFrame();
                    continue;
                }
                let tex: ID3D11Texture2D = res.unwrap().cast().map_err(|e| format!("tex: {e}"))?;
                let r = score(&dev, &ctx, &tex, origin, rect);
                let _ = dup.ReleaseFrame();
                let (magenta, black) = r?;
                return Ok(Shot { magenta, black, how: format!("dda on {name}") });
            }
            last = format!("{name}: no frame within 6 s");
        }
        Err(last)
    }
}

pub fn wgc(rect: RECT) -> Result<Shot, String> {
    let supported = windows::Graphics::Capture::GraphicsCaptureSession::IsSupported()
        .map_err(|e| format!("IsSupported: {e}"))?;
    if !supported {
        return Err("GraphicsCaptureSession not supported".into());
    }
    let (dev, ctx, kind) = match device(None, D3D_DRIVER_TYPE_HARDWARE) {
        Ok((d, c)) => (d, c, "hardware"),
        Err(_) => {
            let (d, c) = device(None, D3D_DRIVER_TYPE_WARP).map_err(|e| format!("device: {e}"))?;
            (d, c, "warp")
        }
    };
    unsafe {
        let dxgi: IDXGIDevice = dev.cast().map_err(|e| format!("dxgi: {e}"))?;
        let d3d: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)
            .and_then(|i| i.cast())
            .map_err(|e| format!("winrt device: {e}"))?;
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| format!("interop: {e}"))?;
        let monitor =
            MonitorFromPoint(POINT { x: rect.left, y: rect.top }, MONITOR_DEFAULTTOPRIMARY);
        let item: GraphicsCaptureItem =
            interop.CreateForMonitor(monitor).map_err(|e| format!("item: {e}"))?;
        let size = item.Size().map_err(|e| format!("size: {e}"))?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &d3d,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )
        .map_err(|e| format!("pool: {e}"))?;
        let session = pool.CreateCaptureSession(&item).map_err(|e| format!("session: {e}"))?;
        session.StartCapture().map_err(|e| format!("start: {e}"))?;
        let mut out = Err(String::from("no frame within 6 s"));
        for _ in 0..60 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let Ok(frame) = pool.TryGetNextFrame() else {
                continue;
            };
            let surface = frame.Surface().map_err(|e| format!("surface: {e}"))?;
            let access: IDirect3DDxgiInterfaceAccess =
                surface.cast().map_err(|e| format!("access: {e}"))?;
            let tex: ID3D11Texture2D = access.GetInterface().map_err(|e| format!("tex: {e}"))?;
            out = score(&dev, &ctx, &tex, (0, 0), rect).map(|(magenta, black)| Shot {
                magenta,
                black,
                how: format!("wgc on {kind} device"),
            });
            break;
        }
        let _ = session.Close();
        let _ = pool.Close();
        out
    }
}
