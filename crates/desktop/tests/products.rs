use egui::accesskit::Role;
use egui_kittest::{Harness, kittest::Queryable};
use mydmsvn_desktop::{
    app::configure_fonts,
    dock::Feature,
    shell::{Shell, render},
};

#[test]
fn products_menu_opens_the_product_screen_and_requires_an_authenticated_scope() {
    let mut harness = Harness::builder()
        .with_size((960.0, 600.0))
        .with_context_setup(configure_fonts)
        .build_ui_state(render, Shell::default());
    harness.get_by_label("Tính năng").click();
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Danh mục hàng hóa")
        .click();
    harness.run();

    assert_eq!(
        harness.state().active_tab().unwrap().feature(),
        Feature::Products
    );
    assert!(
        harness
            .query_by_label("Đăng nhập để xem sản phẩm.")
            .is_some()
    );
}
