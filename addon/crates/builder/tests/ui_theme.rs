//! The page wears airgap-theme: it links the theme's stylesheet ahead of its own, the vendored
//! files are served with the theme's version header, and the UI loads the theme's script.

use axum::http::{HeaderMap, StatusCode, header};
use builder::ui;

fn text(name: &str) -> &'static str {
    ui::FILES
        .iter()
        .find(|(n, _, _)| *n == name)
        .map_or_else(|| panic!("{name} is not served"), |(_, _, t)| *t)
}

#[test]
fn the_page_links_the_theme_before_its_own_styles() {
    let html = text("index.html");
    let theme = html
        .find("href=\"airgap-theme/theme.css\"")
        .expect("theme link");
    let own = html.find("href=\"style.css\"").expect("own link");
    assert!(theme < own, "theme.css comes first");
    assert!(
        html.contains("class=\"scan\""),
        "the animated background is in the page"
    );
    assert!(
        text("js/main.js").contains("import '../airgap-theme/theme.js'"),
        "the theme toggle comes from theme.js"
    );
}

#[test]
fn the_toggle_shows_the_next_of_three_modes() {
    // One toggle element in the page, so theme.js's title and label survive the top bar's re-renders.
    assert!(
        text("index.html").contains(
            r#"<button class="iconbtn" id="theme-toggle" type="button" data-theme-toggle>"#
        ),
        "the toggle is in the page"
    );
    assert!(
        text("airgap-theme/theme.js").contains(r#"MODES = ["dark", "light", "default"]"#),
        "theme.js cycles dark, light and Home Assistant default"
    );
    for mode in ["light", "default", "dark"] {
        assert!(
            text("js/main.js").contains(&format!("'to-{mode}'")),
            "an icon for {mode}"
        );
        assert!(
            text("style.css").contains(&format!(
                r#"#theme-toggle[data-theme-next="{mode}"]>.to-{mode}"#
            )),
            "the {mode} icon shows when {mode} is next"
        );
    }
}

#[tokio::test]
async fn the_vendored_files_are_served_with_the_theme_header() {
    for (name, kind) in [("theme.css", "text/css"), ("theme.js", "text/javascript")] {
        let uri = format!("/airgap-theme/{name}").parse().expect("uri");
        let response = ui::serve(HeaderMap::new(), uri).await;
        assert_eq!(response.status(), StatusCode::OK, "{name}");
        let served = response.headers()[header::CONTENT_TYPE]
            .to_str()
            .expect("type");
        assert!(served.starts_with(kind), "{name} is {served}");
        assert!(
            text(&format!("airgap-theme/{name}")).starts_with("/* airgap-theme 1."),
            "{name} carries the theme version header"
        );
    }
}
