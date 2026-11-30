use api_client::auth::{
    Action, ClientError, Operation, OperationProfile, Phase, SessionClient, SessionView,
};
use client_core::drafts::Scope;
use egui::{ComboBox, Context, TextEdit, Ui};
use tokio::{runtime::Handle, sync::mpsc};

use crate::{recovery_ui::CurrentApi, shell::SessionConnection};

const QUEUE_CAPACITY: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Login,
    Refresh,
    Logout,
}

pub struct SessionUi {
    origin: String,
    profile: Option<OperationProfile>,
    username: String,
    password: String,
    client: Option<(SessionClient, String, OperationProfile)>,
    commands: mpsc::Sender<Queued>,
    completions: mpsc::Receiver<Completion>,
    feedback: Option<ClientError>,
    confirmation: Option<Command>,
    attempt: u64,
    login_attempt: u64,
}

struct Queued {
    attempt: u64,
    operation: Operation,
}

struct Completion {
    attempt: u64,
    result: Result<SessionView, ClientError>,
}

impl SessionUi {
    pub fn new(runtime: Handle, context: Context) -> Self {
        let (commands, mut incoming) = mpsc::channel::<Queued>(QUEUE_CAPACITY);
        let (outgoing, completions) = mpsc::channel(QUEUE_CAPACITY);
        runtime.spawn(async move {
            while let Some(Queued { attempt, operation }) = incoming.recv().await {
                let result = operation.run().await;
                if outgoing.send(Completion { attempt, result }).await.is_err() {
                    break;
                }
                context.request_repaint();
            }
        });

        let configured_profile = std::env::var("MYDMSVN_DESKTOP_OPERATION_MODE")
            .ok()
            .map_or(Ok(OperationProfile::Web5), |mode| {
                mode.parse::<OperationProfile>()
            });
        let invalid_profile = configured_profile.is_err();
        Self {
            origin: std::env::var("MYDMSVN_DESKTOP_ORIGIN").unwrap_or_default(),
            profile: configured_profile.ok(),
            username: String::new(),
            password: String::new(),
            client: None,
            commands,
            completions,
            feedback: invalid_profile.then_some(ClientError::Configuration),
            confirmation: None,
            attempt: 0,
            login_attempt: 0,
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        unsaved: bool,
        bound_scope: Option<&Scope>,
    ) -> SessionConnection {
        for _ in 0..QUEUE_CAPACITY {
            let Ok(completion) = self.completions.try_recv() else {
                break;
            };
            if completion.attempt == self.attempt {
                self.feedback = completion.result.err();
            }
        }
        let view = self.view();
        if view.phase == Phase::Active
            && bound_scope.is_some()
            && bound_scope != view.scope.as_ref()
            && unsaved
        {
            let discard = ui
                .horizontal_wrapped(|ui| {
                    ui.label("Phạm vi máy chủ đã thay đổi. Bạn còn nội dung chưa lưu.");
                    ui.button("Chuyển phạm vi và bỏ thay đổi chưa lưu")
                        .clicked()
                })
                .inner;
            return self.connection(view, discard);
        }
        let password_id = ui.make_persistent_id("auth-password");
        let mut command = None;
        ui.horizontal_wrapped(|ui| match view.phase {
            Phase::SignedOut | Phase::SigningIn | Phase::ReauthenticationRequired => {
                if view.phase == Phase::ReauthenticationRequired {
                    ui.label("Cần đăng nhập lại. Nháp cục bộ vẫn được giữ.");
                }
                let signing_in = view.phase == Phase::SigningIn;
                ui.add_enabled_ui(!signing_in && view.scope.is_none(), |ui| {
                    ui.add(TextEdit::singleline(&mut self.origin).hint_text("https://…"))
                        .accessible_name("Máy chủ HTTPS");
                    ComboBox::from_id_salt("auth-profile")
                        .selected_text(self.profile.map_or("Chọn chế độ API", profile_name))
                        .show_ui(ui, |ui| {
                            for profile in [
                                OperationProfile::Web5,
                                OperationProfile::Web4,
                                OperationProfile::LegacyWeb11,
                            ] {
                                ui.selectable_value(
                                    &mut self.profile,
                                    Some(profile),
                                    profile_name(profile),
                                );
                            }
                        });
                });
                ui.add_enabled_ui(!signing_in, |ui| {
                    ui.add(TextEdit::singleline(&mut self.username).hint_text("Tên đăng nhập"))
                        .accessible_name("Tên đăng nhập");
                    ui.add(
                        TextEdit::singleline(&mut self.password)
                            .id(password_id)
                            .password(true)
                            .hint_text("Mật khẩu"),
                    )
                    .accessible_name("Mật khẩu");
                    if ui.button("Đăng nhập").clicked() {
                        command = Some(Command::Login);
                    }
                });
                if signing_in {
                    ui.label("Đang đăng nhập…");
                } else if view.scope.is_some() && ui.button("Đăng xuất").clicked() {
                    command = Some(Command::Logout);
                }
            }
            Phase::Active | Phase::Refreshing => {
                if let Some(user) = &view.user {
                    ui.label(format!(
                        "Đã đăng nhập · {}",
                        user.display_name.as_deref().unwrap_or(&user.username)
                    ));
                }
                if view.phase == Phase::Refreshing {
                    ui.label("Đang làm mới phiên…");
                } else if ui.button("Làm mới phiên").clicked() {
                    command = Some(Command::Refresh);
                }
                if ui.button("Đăng xuất").clicked() {
                    command = Some(Command::Logout);
                }
                if view.scope.is_none() {
                    ui.label("Máy chủ chưa cung cấp phạm vi lưu nháp.");
                }
            }
            Phase::SigningOut => {
                ui.label("Đang đăng xuất…");
            }
        });

        if let Some(next) = command {
            let changes_account = next == Command::Login
                && bound_scope.is_none()
                && view
                    .user
                    .as_ref()
                    .is_some_and(|user| !user.username.eq_ignore_ascii_case(&self.username));
            if unsaved && (changes_account || next == Command::Logout) {
                self.confirmation = Some(next);
            } else {
                self.confirmation = None;
                self.submit(next);
            }
        }
        if let Some(next) = self.confirmation {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    "Bạn còn nội dung chưa lưu. Lưu hoặc giữ lại nội dung trước khi đổi phiên.",
                );
                let label = if next == Command::Logout {
                    "Đăng xuất và bỏ thay đổi chưa lưu"
                } else {
                    "Đổi tài khoản và bỏ thay đổi chưa lưu"
                };
                if ui.button(label).clicked() {
                    self.confirmation = None;
                    self.submit(next);
                }
                if ui.button("Ở lại bản nháp").clicked() {
                    self.confirmation = None;
                }
            });
        }
        if let Some(error) = &self.feedback {
            ui.label(error_label(error));
        }
        if self.password.is_empty() {
            egui::text_edit::TextEditState::default().store(ui.ctx(), password_id);
        }
        self.connection(self.view(), false)
    }

    fn view(&self) -> SessionView {
        self.client
            .as_ref()
            .map(|(client, ..)| client.view())
            .unwrap_or_default()
    }

    pub(crate) fn authorized_for(&self, scope: &Scope) -> Option<CurrentApi> {
        let (client, ..) = self.client.as_ref()?;
        let view = client.view();
        (view.phase == Phase::Active && view.scope.as_ref() == Some(scope)).then(|| CurrentApi {
            client: client.clone(),
            generation: view.generation,
            scope: scope.clone(),
        })
    }

    fn submit(&mut self, command: Command) {
        let permit = match self.commands.try_reserve() {
            Ok(permit) => permit,
            Err(_) => {
                self.feedback = Some(ClientError::Busy);
                return;
            }
        };
        if command == Command::Login {
            let Some(profile) = self.profile else {
                self.feedback = Some(ClientError::Configuration);
                return;
            };
            if self
                .client
                .as_ref()
                .is_none_or(|(_, origin, current)| origin != &self.origin || *current != profile)
            {
                match SessionClient::new(&self.origin, profile) {
                    Ok(client) => self.client = Some((client, self.origin.clone(), profile)),
                    Err(error) => {
                        self.password.clear();
                        self.feedback = Some(error);
                        return;
                    }
                }
            }
        }
        let Some((client, ..)) = &self.client else {
            return;
        };
        let action = match command {
            Command::Login => Action::Login {
                username: self.username.clone(),
                password: std::mem::take(&mut self.password),
            },
            Command::Refresh => Action::Refresh,
            Command::Logout => Action::Logout,
        };
        match client.start(action) {
            Ok(operation) => {
                self.feedback = None;
                self.attempt += 1;
                if command == Command::Login {
                    self.login_attempt = self.attempt;
                }
                if command == Command::Logout {
                    self.username.clear();
                    self.password.clear();
                }
                permit.send(Queued {
                    attempt: self.attempt,
                    operation,
                });
            }
            Err(error) => self.feedback = Some(error),
        }
    }

    fn connection(&self, view: SessionView, discard_unsaved: bool) -> SessionConnection {
        match view.phase {
            Phase::Active => SessionConnection::Active {
                scope: view.scope,
                login_attempt: self.login_attempt,
                discard_unsaved,
            },
            Phase::SignedOut | Phase::SigningOut => SessionConnection::SignedOut,
            Phase::SigningIn | Phase::Refreshing | Phase::ReauthenticationRequired => {
                SessionConnection::Reconnecting
            }
        }
    }
}

fn profile_name(profile: OperationProfile) -> &'static str {
    match profile {
        OperationProfile::Web5 => "WEB5",
        OperationProfile::Web4 => "WEB4",
        OperationProfile::LegacyWeb11 => "Legacy WEB11",
    }
}

fn error_label(error: &ClientError) -> &'static str {
    match error {
        ClientError::Configuration => "Kiểm tra địa chỉ máy chủ HTTPS và chế độ API.",
        ClientError::Busy => "Đang xử lý phiên. Vui lòng thử lại.",
        ClientError::SessionChanged => "Phiên đã thay đổi.",
        ClientError::AuthenticationRequired => {
            "Thông tin đăng nhập không hợp lệ hoặc phiên đã hết hạn."
        }
        ClientError::Forbidden => "Máy chủ từ chối quyền cho thao tác này.",
        ClientError::Validation => "Kiểm tra các trường đăng nhập.",
        ClientError::Conflict => "Thông tin phiên xung đột với máy chủ.",
        ClientError::Network => "Mất kết nối với máy chủ.",
        ClientError::Redirect | ClientError::Protocol => {
            "Phản hồi phiên từ máy chủ không tương thích."
        }
        ClientError::Http(_) => "Máy chủ không hoàn tất thao tác phiên.",
    }
}
