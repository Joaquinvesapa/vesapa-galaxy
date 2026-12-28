use std::borrow::Cow;

pub const LIVE_PAGE_TITLE: &str = "Galaxia de agentes";

const INDEX_HTML_RAW: &str = include_str!("../../web/map/index.html");
const PAGE_JS: &str = include_str!("../../web/map/page.js");
const TOKENS_CSS: &str = include_str!("../../web/map/shared/tokens.css");
const PLANETS_CSS: &str = include_str!("../../web/map/shared/planets.css");
const GALAXY_CSS: &str = include_str!("../../web/map/shared/galaxy.css");
const LAYOUT_JS: &str = include_str!("../../web/map/shared/layout.js");
const MOTION_JS: &str = include_str!("../../web/map/shared/motion.js");
const PAINT_JS: &str = include_str!("../../web/map/shared/paint.js");
const GALAXY_JS: &str = include_str!("../../web/map/shared/galaxy.js");
const BOARD_JS: &str = include_str!("../../web/map/shared/board.js");
const DESIGNS_JS: &str = include_str!("../../web/map/shared/designs.js");
const DESIGNS_CSS: &str = include_str!("../../web/map/shared/designs.css");
/// The 3D sky, compiled from `web/map3d` and committed, so that building the program needs no Node.
const GALAXY_3D_JS: &str = include_str!("../../web/map/3d/galaxy3d.js");

pub struct StaticAsset {
    pub content_type: &'static str,
    pub body: Cow<'static, str>,
}

pub fn live_index_html() -> String {
    INDEX_HTML_RAW
        .replacen(
            "<html lang=\"es\">",
            "<html lang=\"es\" data-live=\"1\">",
            1,
        )
        .replacen(
            "<title>Galaxia</title>",
            &format!("<title>{LIVE_PAGE_TITLE}</title>"),
            1,
        )
        .replacen("<script src=\"shared/data.js\"></script>\n", "", 1)
        .replacen("<script src=\"shared/data.js\"></script>", "", 1)
}

pub fn asset_for_path(path: &str) -> Option<StaticAsset> {
    match path {
        "/" => Some(StaticAsset {
            content_type: "text/html; charset=utf-8",
            body: Cow::Owned(live_index_html()),
        }),
        "/page.js" => Some(StaticAsset {
            content_type: "application/javascript; charset=utf-8",
            body: Cow::Borrowed(PAGE_JS),
        }),
        "/shared/tokens.css" => Some(StaticAsset {
            content_type: "text/css; charset=utf-8",
            body: Cow::Borrowed(TOKENS_CSS),
        }),
        "/shared/planets.css" => Some(StaticAsset {
            content_type: "text/css; charset=utf-8",
            body: Cow::Borrowed(PLANETS_CSS),
        }),
        "/shared/galaxy.css" => Some(StaticAsset {
            content_type: "text/css; charset=utf-8",
            body: Cow::Borrowed(GALAXY_CSS),
        }),
        "/shared/layout.js" => Some(StaticAsset {
            content_type: "application/javascript; charset=utf-8",
            body: Cow::Borrowed(LAYOUT_JS),
        }),
        "/shared/motion.js" => Some(StaticAsset {
            content_type: "application/javascript; charset=utf-8",
            body: Cow::Borrowed(MOTION_JS),
        }),
        "/shared/paint.js" => Some(StaticAsset {
            content_type: "application/javascript; charset=utf-8",
            body: Cow::Borrowed(PAINT_JS),
        }),
        "/shared/board.js" => Some(StaticAsset {
            content_type: "application/javascript; charset=utf-8",
            body: Cow::Borrowed(BOARD_JS),
        }),
        "/shared/designs.js" => Some(StaticAsset {
            content_type: "application/javascript; charset=utf-8",
            body: Cow::Borrowed(DESIGNS_JS),
        }),
        "/shared/designs.css" => Some(StaticAsset {
            content_type: "text/css; charset=utf-8",
            body: Cow::Borrowed(DESIGNS_CSS),
        }),
        "/shared/galaxy.js" => Some(StaticAsset {
            content_type: "application/javascript; charset=utf-8",
            body: Cow::Borrowed(GALAXY_JS),
        }),
        "/3d/galaxy3d.js" => Some(StaticAsset {
            content_type: "application/javascript; charset=utf-8",
            body: Cow::Borrowed(GALAXY_3D_JS),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_live_index_html_has_live_flag_title_and_no_inline_script_or_demo_data() {
        let html = live_index_html();
        assert!(html.contains("<html lang=\"es\" data-live=\"1\">"));
        assert!(html.contains("<title>Galaxia de agentes</title>"));
        assert!(!html.contains("shared/data.js"));
        assert!(html.contains("<script src=\"shared/galaxy.js\"></script>"));
        assert!(html.contains("<script src=\"page.js\"></script>"));
        // Verify zero inline <script> tags so CSP `script-src 'self'` holds strictly.
        for chunk in html.split("<script").skip(1) {
            let tag = chunk.split('>').next().unwrap_or("");
            assert!(
                tag.contains("src=\""),
                "unexpected inline script tag in live index.html: <script{tag}>"
            );
        }
        assert!(asset_for_path("/shared/data.js").is_none());
        assert!(asset_for_path("/page.js").is_some());
        assert!(asset_for_path("/shared/layout.js").is_some());
        assert!(asset_for_path("/shared/galaxy.js").is_some());
        // Every script the page asks for is served, so a new file cannot be forgotten here.
        for src in html.split("<script src=\"").skip(1) {
            let name = src.split('"').next().unwrap_or("");
            assert!(
                asset_for_path(&format!("/{name}")).is_some(),
                "index.html asks for {name}, but the server does not have it"
            );
        }
        assert!(asset_for_path("/shared/tokens.css").is_some());
        assert!(asset_for_path("/shared/planets.css").is_some());
        assert!(asset_for_path("/shared/galaxy.css").is_some());
        assert!(asset_for_path("/shared/designs.css").is_some());
    }

    #[test]
    fn test_the_3d_sky_is_served_but_the_page_only_asks_for_it_when_it_is_chosen() {
        let script = GALAXY_JS
            .split("SKY_SRC = \"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("galaxy.js names the script of the 3D sky");
        assert!(
            !live_index_html().contains(script),
            "index.html must not load {script}: the map opens in 2D without it"
        );
        let asset = asset_for_path(&format!("/{script}")).unwrap_or_else(|| {
            panic!("galaxy.js asks for {script}, but the server does not have it")
        });
        assert_eq!(asset.content_type, "application/javascript; charset=utf-8");
        assert!(asset.body.contains("Galaxy3D"));
    }
}
