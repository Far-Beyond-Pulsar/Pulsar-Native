use crate::components::FileManagerDrawer;

impl FileManagerDrawer {
    pub(crate) fn ensure_thumbnail(
        &mut self,
        path: &std::path::Path,
        cx: &mut gpui::Context<Self>,
    ) {
        if self.thumbnails.contains_key(path) {
            return;
        }
        // Asked once a path: `None` stays for one that has no picture.
        self.thumbnails.insert(path.to_path_buf(), None);
        // The formats are images and what the plugins registered a renderer
        // for; a folder is one only as an asset with such a renderer.
        ui_common::asset_thumbnails::register_thumbnail_renderers();
        if !ui_common::thumbnails::supports_thumbnail(path) {
            return;
        }
        let abs = path.to_path_buf();
        let root = self.thumbnail_cache_root.clone();
        let (tx, rx) = smol::channel::bounded::<Option<std::sync::Arc<image::RgbaImage>>>(1);
        ui_common::thumbnails::service().request(abs.clone(), root, move |rgba| {
            let _ = smol::block_on(tx.send(rgba));
        });
        cx.spawn(async move |this, cx| {
            let Ok(maybe) = rx.recv().await else {
                return;
            };
            let img = maybe.map(|rgba| {
                std::sync::Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                    image::Frame::new((*rgba).clone().into())
                ]))
            });
            let _ = cx.update(|cx| {
                this.update(cx, |d, cx| {
                    d.thumbnails.insert(abs, img);
                    cx.notify();
                })
            });
        })
        .detach();
    }

    pub fn set_thumbnail_cache_root(&mut self, root: std::path::PathBuf) {
        self.thumbnail_cache_root = root;
    }
}
