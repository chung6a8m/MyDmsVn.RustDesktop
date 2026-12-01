use egui::accesskit::Role;
use egui_kittest::{Harness, kittest::Queryable};
use mydmsvn_desktop::{
    app::configure_fonts,
    dock::Feature,
    shell::{Shell, render},
};

#[test]
fn warehouse_and_customer_open_distinct_catalog_screens_from_the_real_menu() {
    let mut harness = Harness::builder()
        .with_size((960.0, 600.0))
        .with_context_setup(configure_fonts)
        .build_ui_state(render, Shell::default());
    for (feature, menu, no_scope) in [
        (Feature::Warehouses, "Danh mục kho", "Đăng nhập để xem kho."),
        (
            Feature::Customers,
            "Danh mục khách hàng",
            "Đăng nhập để xem khách hàng.",
        ),
    ] {
        harness.get_by_label("Tính năng").click();
        harness.run();
        harness.get_by_role_and_label(Role::Button, menu).click();
        harness.run();
        assert_eq!(harness.state().active_tab().unwrap().feature(), feature);
        assert!(harness.query_by_label(no_scope).is_some());
    }
}
