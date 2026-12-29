use gpui::{
    AnyElement, IntoElement, ParentElement, SharedString, Styled, StyledImage as _, div, img, px,
};

use crate::theme;

pub(crate) fn avatar(login: &str, size: f32) -> AnyElement {
    let initial: SharedString = login
        .chars()
        .next()
        .map(|first| first.to_uppercase().collect::<String>())
        .unwrap_or_default()
        .into();
    let letter = move || {
        div()
            .size(px(size))
            .flex_none()
            .rounded_full()
            .bg(theme::on_glass())
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(size * 0.55))
            .text_color(theme::text_muted())
            .child(initial.clone())
            .into_any_element()
    };
    if !is_login(login) {
        return letter();
    }
    let pixels_for_a_sharp_picture_on_a_high_density_screen = (size * 2.).ceil();
    let source = format!(
        "https://github.com/{login}.png?size={pixels_for_a_sharp_picture_on_a_high_density_screen}"
    );
    img(source)
        .size(px(size))
        .flex_none()
        .rounded_full()
        .with_loading(letter.clone())
        .with_fallback(letter)
        .into_any_element()
}

fn is_login(name: &str) -> bool {
    (1..=39).contains(&name.len())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_github_login_asks_github_for_its_picture() {
        assert!(is_login("Darell-T"));
        assert!(!is_login("Kratos bot"), "a commit author's plain name");
        assert!(!is_login("github-actions[bot]"));
        assert!(!is_login("-dash"));
        assert!(!is_login(""));
    }
}
