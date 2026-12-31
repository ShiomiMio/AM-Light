//! Pictures for small windows of their own, such as the tray menu, drawn with the app's own fonts,
//! icons and covers.
use super::*;

impl D2DRenderer {
    /// Draws one picture of a borderless window. `paint` starts on a clear surface. Call it only
    /// between two frames of the main window: both use the same device context.
    pub fn paint_popup(
        &mut self,
        swap_chain: &IDXGISwapChain1,
        scale: f32,
        paint: impl FnOnce(&mut Self),
    ) -> Result<(), String> {
        let props = popup_bitmap_props(scale, D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW);
        let target = unsafe {
            let surface: IDXGISurface = swap_chain
                .GetBuffer(0)
                .map_err(|e| format!("GetBuffer(popup): {e}"))?;
            let _d3d_lock = self.lock_d3d_render();
            self.dc
                .CreateBitmapFromDxgiSurface(&surface, Some(&props))
                .map_err(|e| format!("CreateBitmapFromDxgiSurface(popup): {e}"))?
        };
        self.paint_on(&target, scale, paint)?;
        let _d3d_lock = self.lock_d3d_render();
        unsafe { swap_chain.Present(0, DXGI_PRESENT(0)) }
            .ok()
            .map_err(|e| format!("Present(popup): {e}"))
    }

    fn paint_on(
        &mut self,
        target: &ID2D1Bitmap1,
        scale: f32,
        paint: impl FnOnce(&mut Self),
    ) -> Result<(), String> {
        let main_scale = std::mem::replace(&mut self.dpi_scale, scale);
        // Text over the main window's glass gets a shadow; that glass is not here.
        let main_glass = std::mem::take(&mut *self.last_glass_surface_rects.borrow_mut());
        unsafe {
            self.dc.SetTarget(target);
            self.dc.SetDpi(96.0 * scale, 96.0 * scale);
            self.dc.BeginDraw();
            self.restore_default_dc_aa_state();
            self.dc.SetTransform(&Matrix3x2::identity());
            self.dc.Clear(None);
        }
        paint(self);
        let ended = {
            let _d3d_lock = self.lock_d3d_render();
            unsafe { self.dc.EndDraw(None, None) }
        };
        self.dc_flush_seq.set(self.dc_flush_seq.get().wrapping_add(1));
        self.dpi_scale = main_scale;
        *self.last_glass_surface_rects.borrow_mut() = main_glass;
        unsafe {
            match self.target_bitmap {
                Some(ref main) => self.dc.SetTarget(main),
                None => self.dc.SetTarget(None),
            }
            self.dc.SetDpi(96.0 * main_scale, 96.0 * main_scale);
        }
        ended.map_err(|e| format!("EndDraw(popup): {e}"))
    }

    /// Saves what [`Self::paint_popup`] would show, `w` x `h` DIP large.
    #[cfg(test)]
    pub fn save_popup_to_png(
        &mut self,
        (w, h): (f32, f32),
        scale: f32,
        path: &std::path::Path,
        paint: impl FnOnce(&mut Self),
    ) -> Result<(), String> {
        use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_MAP_OPTIONS_READ};
        let size = D2D_SIZE_U {
            width: (w * scale).round() as u32,
            height: (h * scale).round() as u32,
        };
        let new_bitmap = |options| unsafe {
            self.dc
                .CreateBitmap(size, None, 0, &popup_bitmap_props(scale, options))
                .map_err(|e| format!("CreateBitmap(popup): {e}"))
        };
        let target = new_bitmap(D2D1_BITMAP_OPTIONS_TARGET)?;
        let copy = new_bitmap(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW)?;
        self.paint_on(&target, scale, paint)?;
        let row = size.width as usize * 4;
        let mut px = Vec::with_capacity(row * size.height as usize);
        unsafe {
            copy.CopyFromBitmap(None, &target, None).map_err(|e| format!("copy: {e}"))?;
            let map = copy.Map(D2D1_MAP_OPTIONS_READ).map_err(|e| format!("map: {e}"))?;
            for y in 0..size.height as usize {
                px.extend_from_slice(std::slice::from_raw_parts(map.bits.add(y * map.pitch as usize), row));
            }
            let _ = copy.Unmap();
        }
        self.write_bgra_to_png(size.width, size.height, &px, path)
    }
}

fn popup_bitmap_props(scale: f32, options: D2D1_BITMAP_OPTIONS) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0 * scale,
        dpiY: 96.0 * scale,
        bitmapOptions: options,
        colorContext: std::mem::ManuallyDrop::new(None),
    }
}
