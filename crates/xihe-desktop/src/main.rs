//! Xihe 桌面终端入口。

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 700.0])
            .with_title("Xihe"),
        ..Default::default()
    };
    eframe::run_native(
        "xihe",
        options,
        Box::new(|cc| {
            #[cfg(target_os = "macos")]
            add_chinese_font(&cc.egui_ctx);
            Ok(Box::new(xihe_desktop::ui::XiheApp::new(
                cc.egui_ctx.clone(),
            )))
        }),
    )
}

// 系统字体只作回退，保留终端原来的 ASCII 字宽。
#[cfg(target_os = "macos")]
fn add_chinese_font(ctx: &eframe::egui::Context) -> bool {
    use eframe::egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
    use eframe::egui::{FontData, FontFamily};

    let Some(bytes) = [
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/STHeiti Light.ttc",
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    ]
    .into_iter()
    .find_map(|path| std::fs::read(path).ok()) else {
        return false;
    };
    let families = [FontFamily::Monospace, FontFamily::Proportional]
        .into_iter()
        .map(|family| InsertFontFamily {
            family,
            priority: FontPriority::Lowest,
        })
        .collect();
    ctx.add_font(FontInsert::new(
        "xihe-cjk",
        FontData::from_owned(bytes),
        families,
    ));
    true
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn agent_and_terminal_can_render_chinese() {
    use eframe::egui::{Context, FontId};
    let ctx = Context::default();
    if add_chinese_font(&ctx) {
        let _ = ctx.run(Default::default(), |ctx| {
            ctx.fonts_mut(|fonts| {
                for id in [FontId::monospace(14.0), FontId::proportional(14.0)] {
                    assert!(fonts.has_glyphs(&id, "羲和中文终端"));
                }
            });
        });
    }
}
