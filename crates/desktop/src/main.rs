use mydmsvn_desktop::{
    app::{configure_fonts, record_native_startup},
    receipt_workflow::ReceiptWorkflow,
    recovery::WriteGate,
    sales_workflow::SalesWorkflow,
    session_ui::SessionUi,
    shell::Shell,
    storage::Worker,
};

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([960.0, 600.0])
            .with_min_inner_size([520.0, 300.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native(
        "MyDmsVn",
        options,
        Box::new(|context| {
            configure_fonts(&context.egui_ctx);
            record_native_startup(context.wgpu_render_state.is_some());
            if let Some(render_state) = &context.wgpu_render_state {
                eprintln!("MyDmsVn renderer: {:?}", render_state.adapter.get_info());
            }
            let worker = Worker::for_app(context.egui_ctx.clone())?;
            let runtime = worker.runtime_handle();
            let session = SessionUi::new(runtime.clone(), context.egui_ctx.clone());
            let data = Worker::data_directory()?;
            let gate = WriteGate::new(data.join("pending.sqlite3"));
            let documents = data.join("workspace.sqlite3");
            let receipts = ReceiptWorkflow::new(documents.clone());
            let sales = SalesWorkflow::new(documents);
            Ok(Box::new(
                Shell::with_runner(worker)
                    .with_session(session)
                    .with_recovery(gate, runtime, context.egui_ctx.clone())
                    .with_receipts(receipts)
                    .with_sales(sales),
            ))
        }),
    )
}
