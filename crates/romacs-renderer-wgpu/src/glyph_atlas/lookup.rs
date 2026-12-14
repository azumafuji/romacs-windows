//! Glyph lookup, page allocation and upload. Cached entries pin their page
//! for the whole queue submission.

use super::pages::{AtlasPage, PageAllocResult, PageGpu};
use super::types::{
    AnyAtlasEntry, AtlasContentRect, AtlasEntry, GlyphAtlasError, GlyphAtlasHandle, GlyphMaterialKind,
    GlyphMetrics, PageId, PixelSize, RasterizedGlyphPixels, SubpixelRequest, UvRect,
};
use super::{
    CachedGlyph, CachedComposedGlyphKey, CachedGlyphKey, ComposedGlyphKey,
    GlyphKey, RasterizeResult, SingleCharGlyph, WgpuGlyphAtlas, key_uses_default_font_metrics,
};
use romacs_display_protocol::face::Face;
use romacs_display_protocol::types::FaceId;

impl WgpuGlyphAtlas {
    pub(super) fn rasterize_result_to_pixels(
        result: RasterizeResult,
    ) -> Result<RasterizedGlyphPixels, GlyphAtlasError> {
        let size = PixelSize::new(result.width, result.height).ok_or(GlyphAtlasError::ZeroSize)?;
        RasterizedGlyphPixels {
            material: result.pixel_kind.material(),
            size,
            bytes: result.pixel_data,
        }
        .validated()
    }

    fn upload_to_atlas_page(
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        content_rect: AtlasContentRect,
        pixel_data: &[u8],
        glyph_w: u32,
        glyph_h: u32,
        bytes_per_pixel: u32,
    ) {
        crate::cost::add(crate::cost::BYTES_UPLOADED, pixel_data.len());
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: content_rect.x(),
                    y: content_rect.y(),
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            pixel_data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(glyph_w * bytes_per_pixel),
                rows_per_image: Some(glyph_h),
            },
            wgpu::Extent3d {
                width: glyph_w,
                height: glyph_h,
                depth_or_array_layers: 1,
            },
        );
    }

    /// Forget every cached glyph on the MATERIAL page EVICTED.
    fn remove_page_entries(&mut self, material: GlyphMaterialKind, evicted: PageId) {
        let on_page = |entry: AnyAtlasEntry| {
            entry.material_kind() == material && entry.entry().page() == evicted
        };
        self.atlas_cache.retain(|_, v| !on_page(v.handle.entry));
        self.atlas_composed_cache.retain(|_, v| !on_page(v.handle.entry));
    }

    fn allocate_page_slot(
        &mut self,
        material: GlyphMaterialKind,
        size: PixelSize,
        device: &wgpu::Device,
    ) -> Option<PageAllocResult> {
        let gpu = PageGpu { device, layout: &self.bind_group_layout, sampler: &self.sampler };
        self.atlas_pages.allocate(material, size, &gpu, self.frame_number)
    }

    /// A SIZE slot on a MATERIAL page, evicting the least recently used
    /// unpinned page of that material when every page is full.
    pub(super) fn allocate_with_eviction(
        &mut self,
        material: GlyphMaterialKind,
        size: PixelSize,
        device: &wgpu::Device,
    ) -> Result<PageAllocResult, GlyphAtlasError> {
        if !self.atlas_config.can_fit(size) {
            return Err(GlyphAtlasError::GlyphTooLarge);
        }
        if let Some(allocation) = self.allocate_page_slot(material, size, device) {
            return Ok(allocation);
        }
        let victim = self
            .atlas_pages
            .lru_unpinned(material)
            .ok_or(GlyphAtlasError::AllPagesPinned { material })?;
        let (evicted_id, _) = self
            .atlas_pages
            .reset_page(material, victim, self.frame_number)
            .ok_or(GlyphAtlasError::PageBudgetExhausted { material })?;
        tracing::debug!(
            target: "glyph_atlas_invalidate",
            ?material,
            ?evicted_id,
            frame = self.frame_number,
            "atlas page evicted (working set exceeds page budget)"
        );
        self.remove_page_entries(material, evicted_id);
        self.page_evictions_this_frame += 1;
        self.allocate_page_slot(material, size, device)
            .ok_or(GlyphAtlasError::PageBudgetExhausted { material })
    }

    fn rasterize_result_to_atlas_entry(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        result: RasterizeResult,
    ) -> Result<AnyAtlasEntry, GlyphAtlasError> {
        let metrics = GlyphMetrics {
            bearing_x: result.bearing_x,
            bearing_y: result.bearing_y,
            advance_width: result.advance_width,
        };
        let RasterizedGlyphPixels { material, size, bytes } = Self::rasterize_result_to_pixels(result)?;
        let PageAllocResult { page_id, generation, allocation } =
            self.allocate_with_eviction(material, size, device)?;
        let page = self
            .atlas_pages
            .page(material, page_id)
            .ok_or(GlyphAtlasError::StaleAtlasEntry { material, page: page_id.get() })?;
        Self::upload_to_atlas_page(
            queue,
            &page.texture,
            allocation.content_rect,
            &bytes,
            size.width(),
            size.height(),
            material.bytes_per_pixel(),
        );
        let uv = UvRect::from_content_rect(allocation.content_rect, self.atlas_config.page_size);
        let entry = AtlasEntry::new(page_id, generation, allocation.content_rect, uv, metrics);
        Ok(AnyAtlasEntry::new(material, entry))
    }

    /// The page ENTRY lives on, while it still holds ENTRY's generation.
    fn live_page(&self, entry: AnyAtlasEntry) -> Result<&AtlasPage, GlyphAtlasError> {
        let (material, glyph) = (entry.material_kind(), entry.entry());
        self.atlas_pages
            .page(material, glyph.page())
            .filter(|page| glyph.matches_generation(page.generation))
            .ok_or(GlyphAtlasError::StaleAtlasEntry { material, page: glyph.page().get() })
    }

    pub(crate) fn get_or_create_atlas(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: &GlyphKey,
        face: Option<&Face>,
        subpixel: SubpixelRequest,
    ) -> Option<GlyphAtlasHandle> {
        let default_face = if face.is_none() { self.default_face.clone() } else { None };
        match self.get_or_create_atlas_result(device, queue, key, face.or(default_face.as_deref()), subpixel) {
            Ok(handle) => Some(handle),
            Err(err) => {
                if !matches!(err, GlyphAtlasError::Whitespace) {
                    tracing::warn!(?err, charcode = key.charcode, "glyph atlas lookup failed");
                }
                None
            }
        }
    }

    fn get_or_create_atlas_result(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: &GlyphKey,
        face: Option<&Face>,
        subpixel: SubpixelRequest,
    ) -> Result<GlyphAtlasHandle, GlyphAtlasError> {
        let c =
            char::from_u32(key.charcode).ok_or(GlyphAtlasError::InvalidCharCode(key.charcode))?;
        let font_identity = self.glyph_font_identity_for_char(face, c);
        let cache_key = CachedGlyphKey {
            glyph: key.identity(font_identity),
            mode: self.render_mode_from_request(subpixel),
        };

        if let Some(cached) = self.atlas_cache.get_mut(&cache_key) {
            cached.last_accessed = self.generation;
            self.cache_hits_this_frame += 1;
            let handle = cached.handle;
            self.atlas_pages.pin(handle.entry, self.frame_number)?;
            return Ok(handle);
        }

        let whitespace = if c.is_whitespace() {
            if self.whitespace_skip.contains(&cache_key) {
                return Err(GlyphAtlasError::Whitespace);
            }
            let Some(SingleCharGlyph::MissingPrimaryAscii { advance_width }) =
                self.try_fast_single_char_glyph(c, face)
            else {
                // ASCII always uses the same primary font. Other whitespace
                // can still engage fallback when an exact binding is absent.
                if c.is_ascii() {
                    self.whitespace_skip.insert(cache_key);
                }
                return Err(GlyphAtlasError::Whitespace);
            };
            Some(self.rasterize_missing_primary_ascii(advance_width, face.ok_or(GlyphAtlasError::RasterizeFailed)?))
        } else {
            None
        };
        tracing::debug!(
            target: "glyph_atlas_invalidate",
            charcode = key.charcode,
            ch = %c,
            font_size_bits = key.font_size_bits,
            font_identity,
            mode = ?cache_key.mode,
            cache_len = self.atlas_cache.len(),
            "single-glyph atlas MISS"
        );
        let result = whitespace.or_else(|| {
            self.rasterize_glyph(c, face, matches!(subpixel, SubpixelRequest::Enabled), key.cell_box)
        }).ok_or(GlyphAtlasError::RasterizeFailed)?;
        self.cache_raster(device, queue, key, cache_key, result)
    }

    fn cache_raster(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: &GlyphKey,
        cache_key: CachedGlyphKey,
        result: RasterizeResult,
    ) -> Result<GlyphAtlasHandle, GlyphAtlasError> {
        if result.width == 0 || result.height == 0 {
            return Err(GlyphAtlasError::ZeroSize);
        }

        if self.cached_char_width.is_none()
            && key_uses_default_font_metrics(key, self.default_font_size)
        {
            self.cached_char_width = Some(result.advance_width / self.scale_factor);
            self.cached_font_ascent = Some(result.bearing_y / self.scale_factor);
        }

        let entry = self.rasterize_result_to_atlas_entry(device, queue, result)?;

        let handle = GlyphAtlasHandle {
            entry,
            advance_width: entry.advance_width(),
        };

        self.atlas_cache.insert(
            cache_key,
            CachedGlyph {
                handle,
                last_accessed: self.generation,
            },
        );
        self.cache_misses_this_frame += 1;

        Ok(handle)
    }

    pub fn get_or_create_composed_atlas(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        text: &str,
        face_id: FaceId,
        font_size_bits: u32,
        face: Option<&Face>,
        subpixel: SubpixelRequest,
    ) -> Option<GlyphAtlasHandle> {
        let default_face = if face.is_none() { self.default_face.clone() } else { None };
        match self.get_or_create_composed_atlas_result(
            device,
            queue,
            text,
            face_id,
            font_size_bits,
            face.or(default_face.as_deref()),
            subpixel,
        ) {
            Ok(handle) => Some(handle),
            Err(err) => {
                tracing::warn!(?err, text, "composed glyph atlas lookup failed");
                None
            }
        }
    }

    fn get_or_create_composed_atlas_result(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        text: &str,
        face_id: FaceId,
        font_size_bits: u32,
        face: Option<&Face>,
        subpixel: SubpixelRequest,
    ) -> Result<GlyphAtlasHandle, GlyphAtlasError> {
        let (font_identity, glyph_stream_identity) = self.composed_identity(face, text);
        let key = ComposedGlyphKey { text: text.into(), face_id, font_size_bits, font_identity, glyph_stream_identity };
        let cache_key = CachedComposedGlyphKey { glyph: key.identity(), mode: self.render_mode_from_request(subpixel) };

        if let Some(cached) = self.atlas_composed_cache.get_mut(&cache_key) {
            cached.last_accessed = self.generation;
            self.cache_hits_this_frame += 1;
            let handle = cached.handle;
            self.atlas_pages.pin(handle.entry, self.frame_number)?;
            return Ok(handle);
        }

        let enable_subpixel = matches!(subpixel, SubpixelRequest::Enabled);
        tracing::debug!(
            target: "glyph_atlas_invalidate",
            text,
            ?face_id,
            font_size_bits,
            font_identity,
            mode = ?cache_key.mode,
            cache_len = self.atlas_composed_cache.len(),
            "composed atlas MISS"
        );
        // Prefer the layout-shaped exact glyphs; re-shape the cluster text
        // only when this (face, text) wasn't published (render-side
        // fallback, e.g. renderer-owned chrome text).
        let result = self
            .rasterize_shaped_cluster_if_published(text, face, enable_subpixel)
            .or_else(|| self.rasterize_unpublished_text(text, face, enable_subpixel))
            .ok_or(GlyphAtlasError::RasterizeFailed)?;
        if result.width == 0 || result.height == 0 {
            return Err(GlyphAtlasError::ZeroSize);
        }
        let entry = self.rasterize_result_to_atlas_entry(device, queue, result)?;
        self.atlas_pages.pin(entry, self.frame_number)?;
        let handle = GlyphAtlasHandle {
            entry,
            advance_width: entry.advance_width(),
        };

        self.atlas_composed_cache.insert(
            cache_key,
            CachedGlyph {
                handle,
                last_accessed: self.generation,
            },
        );
        self.cache_misses_this_frame += 1;

        Ok(handle)
    }

    pub(crate) fn atlas_bind_group(
        &self,
        entry: AnyAtlasEntry,
    ) -> Result<&wgpu::BindGroup, GlyphAtlasError> {
        self.live_page(entry).map(|page| &page.bind_group)
    }
}
