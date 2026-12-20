//! Live window visuals. Each source stays at its native pixel size until the
//! last transform. The undocumented DWM visual factory is optional. All
//! supported Windows builds have the public thumbnail path as a fallback.
use crate::{
    desktop::Entry,
    space::{Point, View},
};
use anyhow::{Context, Result, ensure};
use std::{ffi::c_void, ptr::null_mut};
use windows::{
    Win32::{
        Foundation::HWND as Window,
        Graphics::{Direct2D::Common::*, DirectComposition::*},
    },
    core::{IUnknown, Interface},
};
use windows_numerics::Matrix3x2;
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Dwm::*,
        System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    },
    core::w,
};

type VisualFactory = unsafe extern "system" fn(
    HWND,
    HWND,
    u32,
    *mut DWM_THUMBNAIL_PROPERTIES,
    *mut c_void,
    *mut *mut c_void,
    *mut isize,
) -> i32;

struct Source {
    visual: IDCompositionVisual,
    handle: isize,
    size: Point,
}
impl Drop for Source {
    fn drop(&mut self) {
        unsafe {
            DwmUnregisterThumbnail(self.handle);
        }
    }
}
impl Source {
    fn native_size(&self, item: &Entry) -> Point {
        // Minimized windows report an icon rectangle at -32000. Games can
        // also have overscan, so fit the actual source to their monitor.
        if item.full.is_some() {
            return self.size;
        }
        crate::desktop::bounds(item.key.hwnd())
            .filter(|r| {
                r.size.x > 0.
                    && r.size.y > 0.
                    && unsafe {
                        windows_sys::Win32::UI::WindowsAndMessaging::IsIconic(item.key.hwnd())
                    } == 0
            })
            .map_or(item.area.size, |a| a.size)
    }
    fn create(
        factory: VisualFactory,
        device: &IDCompositionDesktopDevice,
        dst: HWND,
        src: HWND,
    ) -> Result<Self> {
        unsafe {
            // Query the actual unscaled DWM texture. The outer window rectangle
            // may include invisible resize borders or differ because of DPI.
            let mut temp = 0;
            let mut size = SIZE::default();
            ensure!(
                DwmRegisterThumbnail(dst, src, &mut temp) >= 0,
                "DWM source unavailable"
            );
            let ok = DwmQueryThumbnailSourceSize(temp, &mut size);
            DwmUnregisterThumbnail(temp);
            ensure!(ok >= 0 && size.cx > 0 && size.cy > 0, "Empty DWM source");
            let frame = RECT {
                left: 0,
                top: 0,
                right: size.cx,
                bottom: size.cy,
            };
            let mut props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_VISIBLE
                    | DWM_TNP_RECTDESTINATION
                    | DWM_TNP_RECTSOURCE
                    | DWM_TNP_SOURCECLIENTAREAONLY
                    | DWM_TNP_OPACITY,
                rcDestination: frame,
                rcSource: frame,
                opacity: 255,
                fVisible: 1,
                fSourceClientAreaOnly: 0,
            };
            let mut raw = null_mut();
            let mut handle = 0;
            let hr = factory(
                dst,
                src,
                2,
                &mut props,
                device.as_raw(),
                &mut raw,
                &mut handle,
            );
            ensure!(hr >= 0 && !raw.is_null(), "DWM visual unavailable ({hr:X})");
            Ok(Self {
                handle,
                visual: IDCompositionVisual::from_raw(raw),
                size: Point::new(size.cx, size.cy),
            })
        }
    }
}

struct Layer {
    source: Source,
    container: IDCompositionVisual2,
    effect: IDCompositionAffineTransform2DEffect,
    index: usize,
    scale: (f32, f32),
    initial: Point,
    direct: bool,
    visible: bool,
    arrived: bool,
    offset: (i32, i32),
}
pub struct Scene {
    create: VisualFactory,
    target: IDCompositionTarget,
    layers: Vec<Layer>,
    wall: Option<Source>,
    device: IDCompositionDesktopDevice,
}

impl Scene {
    pub fn new(h: HWND, screen: Point, items: &[Entry], wall: Option<HWND>) -> Result<Self> {
        unsafe {
            let dll = GetModuleHandleW(w!("dwmapi.dll"));
            ensure!(!dll.is_null());
            // DwmpCreateSharedThumbnailVisual (ordinal 147), resolved only
            // within our own process. Explorer and DWM are never modified.
            let entry =
                GetProcAddress(dll, 147usize as *const u8).context("No shared visual API")?;
            let create =
                std::mem::transmute::<unsafe extern "system" fn() -> isize, VisualFactory>(entry);
            let device: IDCompositionDesktopDevice = DCompositionCreateDevice3(None::<&IUnknown>)?;
            let effects: IDCompositionDevice3 = device.cast()?;
            let target = device.CreateTargetForHwnd(Window(h), true)?;
            let root = device.CreateVisual()?;
            root.SetClip2(&D2D_RECT_F {
                left: 0.,
                top: 0.,
                right: screen.x as f32,
                bottom: screen.y as f32,
            })?;
            target.SetRoot(&root)?;
            let mut scene = Self {
                create,
                device,
                target,
                layers: Vec::new(),
                wall: None,
            };
            if let Some(src) = wall {
                let background = Source::create(create, &scene.device, h, src)?;
                if background.size != screen {
                    let transform = Matrix3x2::scale(
                        (screen.x / background.size.x) as f32,
                        (screen.y / background.size.y) as f32,
                    );
                    background.visual.SetTransform2(&transform)?;
                }
                root.AddVisual(&background.visual, true, None::<&IDCompositionVisual>)?;
                scene.wall = Some(background);
            }
            for (index, item) in items.iter().enumerate().rev().filter(|(_, i)| !i.pinned) {
                let source = match Source::create(create, &scene.device, h, item.key.hwnd()) {
                    Ok(source) => source,
                    // A closing window must not degrade all the remaining layers.
                    Err(_) if !item.key.alive() => continue,
                    Err(err) => return Err(err),
                };
                let initial = source.native_size(item);
                let container = scene.device.CreateVisual()?;
                let effect = effects.CreateAffineTransform2DEffect()?;
                effect.SetInterpolationMode(
                    D2D1_2DAFFINETRANSFORM_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                )?;
                effect.SetBorderMode(D2D1_BORDER_MODE_SOFT)?;
                effect.SetSharpness2(0.92)?;
                container.AddVisual(&source.visual, true, None::<&IDCompositionVisual>)?;
                // With a null reference, FALSE inserts above all siblings.
                root.AddVisual(&container, false, None::<&IDCompositionVisual>)?;
                scene.layers.push(Layer {
                    source,
                    container,
                    effect,
                    index,
                    initial,
                    direct: false,
                    visible: false,
                    arrived: false,
                    scale: (-1., -1.),
                    offset: (i32::MIN, i32::MIN),
                });
            }
            Ok(scene)
        }
    }
    pub fn render(&mut self, screen: Point, view: View, items: &[Entry]) -> Result<usize> {
        let mut count = 0;
        unsafe {
            for layer in &mut self.layers {
                let area = view.project(items[layer.index].area);
                let (x, y) = if area.visible(screen) {
                    count += 1;
                    let factor = Point {
                        x: area.size.x / layer.initial.x,
                        y: area.size.y / layer.initial.y,
                    };
                    let scale = (factor.x as f32, factor.y as f32);
                    if !layer.visible {
                        layer.visible = true;
                        layer.arrived = true;
                        crate::desktop::request_paint(items[layer.index].key);
                    }
                    if scale != layer.scale {
                        // Avoid allocating a huge intermediate effect texture.
                        // For extreme scales transform the live visual directly.
                        let direct = scale == (1., 1.)
                            || layer.source.size.x.max(layer.source.size.y) > 6144.
                            || area.size.x.max(area.size.y) > 6144.
                            || scale.0.max(scale.1) > 3.
                            || scale.0.min(scale.1) < 0.125;
                        let matrix = Matrix3x2::scale(scale.0, scale.1);
                        if direct {
                            if !layer.direct {
                                layer.container.SetEffect(None::<&IDCompositionEffect>)?;
                            }
                            layer.source.visual.SetTransform2(&matrix)?;
                        } else {
                            if layer.direct || layer.scale.0 < 0. {
                                if layer.direct {
                                    layer
                                        .source
                                        .visual
                                        .SetTransform2(&Matrix3x2::scale(1., 1.))?;
                                }
                                layer.container.SetEffect(&layer.effect)?;
                            }
                            layer.effect.SetTransformMatrix(&matrix)?;
                        }
                        layer.direct = direct;
                        layer.scale = scale;
                    }
                    // Round the origin once, after projection. Do not stretch
                    // one axis to make an integer-sized bounding rectangle.
                    (area.center()
                        - Point {
                            x: layer.source.size.x * factor.x * 0.5,
                            y: layer.source.size.y * factor.y * 0.5,
                        })
                    .pixels()
                } else {
                    layer.visible = false;
                    (-32000, -32000)
                };
                if layer.offset != (x, y) {
                    layer.container.SetOffsetX2(x as f32)?;
                    layer.container.SetOffsetY2(y as f32)?;
                    layer.offset = (x, y);
                }
            }
            self.device.Commit()?;
        }
        Ok(count)
    }
    // Rebind only newly visible sources once their asynchronous move has
    // had time to settle. Keep the previous visual until the replacement
    // exists and commit the replacement with the transform in one batch.
    pub fn refresh(&mut self, h: HWND, items: &[Entry]) {
        for layer in &mut self.layers {
            if !layer.visible || !layer.arrived {
                continue;
            }
            let item = &items[layer.index];
            if !item.key.alive() {
                continue;
            }
            let Ok(fresh) = Source::create(self.create, &self.device, h, item.key.hwnd()) else {
                continue;
            };
            unsafe {
                if layer
                    .container
                    .AddVisual(&fresh.visual, false, None::<&IDCompositionVisual>)
                    .is_err()
                {
                    continue;
                }
                if layer.container.RemoveVisual(&layer.source.visual).is_err() {
                    let _ = layer.container.RemoveVisual(&fresh.visual);
                    continue;
                }
            }
            layer.initial = fresh.native_size(item);
            layer.source = fresh;
            layer.arrived = false;
            layer.scale = (-1., -1.);
        }
    }
    pub fn has_wallpaper(&self) -> bool {
        self.wall.is_some()
    }
}
impl Drop for Scene {
    fn drop(&mut self) {
        unsafe {
            let _ = self.target.SetRoot(None::<&IDCompositionVisual>);
            let _ = self.device.Commit();
        }
    }
}
