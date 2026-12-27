//! Thin adapter. The video workspace does not import the shell or Tauri.
use super::*;

impl xihe_video_ui::Host for Ui {
    async fn video(
        self,
        action: crate::shared::video::Action,
    ) -> Result<crate::shared::video::Reply, String> {
        call(Request::Video { action }).await
    }
    fn navigation(self) {
        self.mobile.set(true);
    }
    fn language(self) {
        window().toggle_language();
    }
}
