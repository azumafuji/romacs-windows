use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU64, Ordering};

use super::allocator::{Allocation, ShelfAllocator};
use super::types::{
    AnyAtlasEntry, GlyphAtlasConfig, GlyphAtlasError, GlyphMaterialKind, PageId, PixelSize,
};

pub(crate) struct AtlasPage {
    pub id: PageId,
    pub texture: wgpu::Texture,
    pub bind_group: wgpu::BindGroup,
    pub allocator: ShelfAllocator,
    pub generation: u32,
    pub pinned_this_frame: bool,
    pub last_used_frame: u64,
}

pub(crate) struct PageAllocResult {
    pub page_id: PageId,
    pub generation: u32,
    pub allocation: Allocation,
}

/// What a new page's texture and bind group are made with.
pub(crate) struct PageGpu<'a> {
    pub device: &'a wgpu::Device,
    pub layout: &'a wgpu::BindGroupLayout,
    pub sampler: &'a wgpu::Sampler,
}

/// Every atlas page, indexed by [`GlyphMaterialKind::index`].
pub(crate) struct GlyphAtlasPages {
    pages: [Vec<AtlasPage>; 3],
    next_page_id: u32,
    config: GlyphAtlasConfig,
    /// Which set of pages these are: every atlas, and every clear of one,
    /// takes its own, so an entry kept from another never names one of
    /// these pages, whose ids and generations start over.
    epoch: u64,
    /// Slots refused because every page of their material was pinned: each
    /// a glyph left out of what was drawn, to rasterize again later.
    refusals: u64,
}

/// The next set of pages' epoch, unique in the process.
fn next_epoch() -> u64 {
    static EPOCHS: AtomicU64 = AtomicU64::new(1);
    EPOCHS.fetch_add(1, Ordering::Relaxed)
}

impl GlyphAtlasPages {
    pub fn new(config: GlyphAtlasConfig) -> Self {
        Self {
            pages: Default::default(),
            next_page_id: 1,
            config,
            epoch: next_epoch(),
            refusals: 0,
        }
    }

    pub fn clear(&mut self) {
        self.pages.iter_mut().for_each(Vec::clear);
        self.next_page_id = 1;
        self.epoch = next_epoch();
    }

    fn next_page_id_raw(&mut self) -> NonZeroU32 {
        let id = NonZeroU32::new(self.next_page_id).unwrap_or(NonZeroU32::MIN);
        self.next_page_id = id.get().wrapping_add(1).max(1);
        id
    }

    #[cfg(test)]
    pub(crate) fn page_counts(&self) -> (usize, usize, usize) {
        let [alpha, subpixel, color] = &self.pages;
        (alpha.len(), subpixel.len(), color.len())
    }

    pub fn resident_bytes(&self) -> u64 {
        let page_bytes = u64::from(self.config.page_size) * u64::from(self.config.page_size);
        GlyphMaterialKind::ALL
            .iter()
            .map(|material| {
                self.pages[material.index()].len() as u64
                    * page_bytes
                    * u64::from(material.bytes_per_pixel())
            })
            .sum()
    }

    fn new_page(&mut self, material: GlyphMaterialKind, gpu: &PageGpu<'_>, frame: u64) -> AtlasPage {
        let size = self.config.page_size;
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(material.page_label()),
            size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: material.texture_format(),
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Atlas Page Bind Group"),
            layout: gpu.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(gpu.sampler) },
            ],
        });
        AtlasPage {
            id: PageId::new(self.next_page_id_raw()),
            texture,
            bind_group,
            allocator: ShelfAllocator::new(size, self.config.padding),
            generation: 0,
            pinned_this_frame: true,
            last_used_frame: frame,
        }
    }

    /// A SIZE slot on a MATERIAL page, opening a new page while the
    /// material's budget allows; `None` when every page is full.
    pub(crate) fn allocate(
        &mut self,
        material: GlyphMaterialKind,
        size: PixelSize,
        gpu: &PageGpu<'_>,
        frame: u64,
    ) -> Option<PageAllocResult> {
        if !self.config.can_fit(size) {
            return None;
        }
        for page in &mut self.pages[material.index()] {
            if let Some(allocation) = page.allocator.allocate(size) {
                page.pinned_this_frame = true;
                page.last_used_frame = frame;
                return Some(PageAllocResult { page_id: page.id, generation: page.generation, allocation });
            }
        }
        if self.pages[material.index()].len() >= self.config.max_pages_per_material {
            return None;
        }
        let mut page = self.new_page(material, gpu, frame);
        let allocation = page.allocator.allocate(size)?;
        let result = PageAllocResult { page_id: page.id, generation: page.generation, allocation };
        self.pages[material.index()].push(page);
        Some(result)
    }

    pub(crate) fn page(&self, material: GlyphMaterialKind, id: PageId) -> Option<&AtlasPage> {
        self.pages[material.index()].iter().find(|p| p.id == id)
    }

    pub fn begin_frame(&mut self) {
        for page in self.pages.iter_mut().flatten() {
            page.pinned_this_frame = false;
        }
    }

    /// Pin ENTRY's page for FRAME, in one scan, while it still holds
    /// ENTRY's generation.
    pub(crate) fn pin(&mut self, entry: AnyAtlasEntry, frame: u64) -> Result<(), GlyphAtlasError> {
        let (material, glyph) = (entry.material_kind(), entry.entry());
        let page = self.pages[material.index()]
            .iter_mut()
            .find(|p| p.id == glyph.page() && glyph.matches_generation(p.generation))
            .ok_or(GlyphAtlasError::StaleAtlasEntry { material, page: glyph.page().get() })?;
        page.pinned_this_frame = true;
        page.last_used_frame = frame;
        Ok(())
    }

    /// The least recently used unpinned MATERIAL page; None, counted as a
    /// refusal, when every one is pinned.
    pub(crate) fn lru_unpinned(&mut self, material: GlyphMaterialKind) -> Option<usize> {
        let victim = self.pages[material.index()]
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.pinned_this_frame)
            .min_by_key(|(_, p)| p.last_used_frame)
            .map(|(i, _)| i);
        self.refusals += u64::from(victim.is_none());
        victim
    }

    /// Empty the MATERIAL page at INDEX for reuse, bumping its generation so
    /// entries still naming it read as stale.
    pub(crate) fn reset_page(
        &mut self,
        material: GlyphMaterialKind,
        index: usize,
        frame: u64,
    ) -> Option<(PageId, u32)> {
        let page = self.pages[material.index()].get_mut(index)?;
        page.generation = page.generation.wrapping_add(1);
        page.allocator = ShelfAllocator::new(self.config.page_size, self.config.padding);
        page.pinned_this_frame = true;
        page.last_used_frame = frame;
        Some((page.id, page.generation))
    }
}

impl super::WgpuGlyphAtlas {
    /// Which set of pages the atlas holds (`GlyphAtlasPages::epoch`): an
    /// entry taken under another may name a page that is not its own.
    pub(crate) fn pages_epoch(&self) -> u64 {
        self.atlas_pages.epoch
    }

    /// Pin ENTRY's page for this frame, so no glyph this frame rasterizes
    /// evicts it; false when the page no longer holds ENTRY.
    pub(crate) fn pin_live(&mut self, entry: AnyAtlasEntry) -> bool {
        self.atlas_pages.pin(entry, self.frame_number).is_ok()
    }

    /// The glyphs refused a slot so far because every page they could take
    /// was pinned (`GlyphAtlasPages::refusals`): what was drawn meanwhile
    /// lacks them.
    pub(crate) fn refusals(&self) -> u64 {
        self.atlas_pages.refusals
    }

    /// Hold at most `MAX_PAGES` pages of `PAGE_SIZE` pixels per material, emptied.
    #[cfg(test)]
    pub(crate) fn shrink(&mut self, page_size: u32, max_pages: usize) {
        self.atlas_config.page_size = page_size;
        self.atlas_config.max_pages_per_material = max_pages;
        self.atlas_pages = GlyphAtlasPages::new(self.atlas_config);
    }
}

#[cfg(test)]
mod tests;
