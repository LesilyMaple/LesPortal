use super::*;

impl LibraryWindow {
    pub(super) fn cloud_connect(&mut self, create: bool, cx: &mut Context<Self>) {
        if self.cloud_busy() {
            return;
        }
        let Some(editor) = self.cloud_page.as_ref() else {
            return;
        };
        let Some(mut config) = editor.draft(cx) else {
            self.local_error = Some("请检查自定义频率。".into());
            cx.notify();
            return;
        };
        let action = if editor.connected && editor.mode != Mode::Backup {
            CloudAction::Preview(Box::new(config), String::new())
        } else {
            let password = editor.password.read(cx).value().to_string();
            if matches!(editor.mode, Mode::Create | Mode::Backup)
                && (password.trim().chars().count() < 12
                    || password.len() > 1024
                    || password.starts_with("LP1-"))
            {
                self.local_error = Some(
                    "口令去掉首尾空白后至少需要 12 个字符，最多 1024 字节，不能以 LP1- 开头。"
                        .into(),
                );
                cx.notify();
                return;
            }
            if password.is_empty()
                || (matches!(editor.mode, Mode::Create | Mode::Backup)
                    && editor.repeat.read(cx).value().as_ref() != password.as_str())
            {
                self.local_error = Some("请填写口令，新建时两次输入的口令须一致。".into());
                cx.notify();
                return;
            }
            match editor.mode {
                Mode::Backup | Mode::Restore => {
                    let Some(path) = editor.file.clone() else {
                        return;
                    };
                    if editor.mode == Mode::Backup {
                        if !editor.connected {
                            config.preset = editor.backup_preset;
                        }
                        CloudAction::Backup(Box::new(config), password, path)
                    } else {
                        CloudAction::ReadBackup(password, path)
                    }
                }
                Mode::Create | Mode::Join => {
                    if create != (editor.mode == Mode::Create) {
                        return;
                    }
                    config.credentials.secret = editor.secret.read(cx).value().to_string();
                    if create {
                        CloudAction::Create(Box::new(config), password)
                    } else {
                        CloudAction::Preview(Box::new(config), password)
                    }
                }
            }
        };
        self.cloud_send(action, cx);
        if self.pending.is_some()
            && let Some(editor) = self.cloud_page.as_mut()
        {
            editor.exporting = editor.mode == Mode::Backup;
            editor.resolutions.clear();
            editor.page = 0;
        }
    }

    fn cloud_file(&mut self, exporting: bool, cx: &mut Context<Self>) {
        if self.cloud_busy() {
            return;
        }
        self.picking = true;
        self.local_error = None;
        cx.notify();
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: !exporting,
            directories: exporting,
            multiple: false,
            prompt: Some(
                if exporting {
                    "选择备份目录"
                } else {
                    "选择加密备份文件"
                }
                .into(),
            ),
        });
        cx.spawn(async move |view, cx| {
            let selection = paths.await;
            let _ = view.update(cx, |v, cx| {
                v.picking = false;
                cx.notify();
                if v.page != ShellPage::Cloud || v.cloud_busy() {
                    return;
                }
                let Some(e) = v.cloud_page.as_mut() else {
                    return;
                };
                if (exporting && e.mode != Mode::Backup) || (!exporting && e.mode != Mode::Restore)
                {
                    return;
                }
                match selection {
                    Ok(Ok(Some(paths))) => {
                        if let Some(mut path) = paths.into_iter().next() {
                            if exporting {
                                let stamp = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .unwrap_or_default()
                                    .as_secs();
                                path.push(format!("LesPortal-{stamp}.lpbackup"));
                            }
                            e.file = Some(path);
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => v.local_error = Some(lesportal_ui::zh!("library.chooseFailed").into()),
                }
            });
        })
        .detach();
    }

    fn cloud_account(&self, e: &Editor, cx: &mut Context<Self>) -> Div {
        let provider = e.config.credentials.provider;
        if self.state.cloud.authorized {
            return design::group()
                .child(self.platform_title("OneDrive 已授权"))
                .child(self.platform_hint("授权仅用于读写应用文件夹。要更换账户，请先断开。", cx))
                .child(
                    design::actions().child(
                        main_style::button("cloud-clear-auth")
                            .outline()
                            .label("取消授权连接")
                            .disabled(self.cloud_busy())
                            .on_click(
                                cx.listener(|v, _, _, cx| {
                                    v.cloud_send(CloudAction::Disconnect, cx)
                                }),
                            ),
                    ),
                );
        }
        let service = self.cloud_choice(
            "cloud-provider",
            "存储服务",
            provider,
            SERVICES,
            |e, provider, w, cx| {
                e.config.credentials = Credentials {
                    provider,
                    ..Credentials::default()
                };
                for input in [
                    &e.account,
                    &e.endpoint,
                    &e.secret,
                    &e.bucket,
                    &e.region,
                    &e.password,
                    &e.repeat,
                ] {
                    input.update(cx, |i, cx| i.set_value("", w, cx));
                }
            },
            cx,
        );
        let fields = design::group().child(service);
        match provider {
            Provider::Nutstore | Provider::WebDav => fields
                .when(provider == Provider::Nutstore, |d| d.child(self.platform_hint(
                    "将连接 https://dav.jianguoyun.com/dav/。请在坚果云安全选项里生成应用密码。", cx)))
                .when(provider == Provider::WebDav, |d| d.child(self.cloud_field("WebDAV 地址（含 https:// 和目录）", &e.endpoint)))
                .child(self.cloud_field("账号", &e.account))
                .child(self.cloud_field("应用密码", &e.secret)),
            Provider::OneDrive => fields
                .child(self.platform_hint("使用个人 Microsoft 账户的公共客户端应用 ID。请自行打开提示中的网页并输入设备代码。授权后将使用 OneDrive 应用文件夹。", cx))
                .child(self.cloud_field("应用 ID", &e.account))
                .child(design::actions().child(main_style::button("cloud-authorize").outline()
                    .label("获取设备代码")
                    .disabled(self.cloud_busy() || e.account.read(cx).value().trim().is_empty())
                    .on_click(cx.listener(|v, _, _, cx| {
                        if let Some(e) = &v.cloud_page {
                            let id = e.account.read(cx).value().trim().to_owned();
                            v.cloud_send(CloudAction::Authorize(id), cx);
                        }
                    }))))
                .when(self.state.cloud.busy, |d| d.child(design::actions().child(
                    main_style::button("cloud-cancel-login").outline().label("取消授权连接")
                        .disabled(self.cloud_blocked())
                        .on_click(cx.listener(|v, _, _, cx| {
                            if !v.state.cloud.connected && !v.state.cloud.authorized && v.state.cloud.busy {
                                v.cloud_send(CloudAction::Disconnect, cx);
                            }
                        })),
                ))),
            Provider::R2 | Provider::S3 => fields
                .child(self.platform_hint(if provider == Provider::R2 {
                    "填写 https://〈账号 ID〉.r2.cloudflarestorage.com，区域使用 auto。密钥只需所选桶的对象读写权限。"
                } else {
                    "填写支持路径式访问的 HTTPS 服务地址，地址里请勿包含桶名。密钥只需所选桶的对象读写权限。"
                }, cx))
                .child(self.cloud_field("服务地址", &e.endpoint))
                .child(self.cloud_field("桶名", &e.bucket))
                .when(provider == Provider::S3, |d| d.child(self.cloud_field("区域", &e.region)))
                .child(self.cloud_field("Access Key ID", &e.account))
                .child(self.cloud_field("Secret Access Key", &e.secret)),
        }
    }

    pub(super) fn cloud_start(&self, e: &Editor, cx: &mut Context<Self>) -> Div {
        let mut card = self.settings_card(cx);
        if !e.connected && !self.state.cloud.authorized {
            let modes: &'static [_] = if self.state.official.onboarding {
                &[(Mode::Join, "从云端恢复"), (Mode::Restore, "从备份恢复")]
            } else {
                &[
                    (Mode::Join, "加入已有空间"),
                    (Mode::Create, "新建同步空间"),
                    (Mode::Backup, "本地备份"),
                    (Mode::Restore, "从备份恢复"),
                ]
            };
            card = card.child(self.cloud_choice(
                "cloud-mode",
                "操作",
                e.mode,
                modes,
                |e, mode, w, cx| {
                    e.mode = mode;
                    e.file = None;
                    for input in [&e.password, &e.repeat, &e.secret] {
                        input.update(cx, |i, cx| i.set_value("", w, cx));
                    }
                },
                cx,
            ));
        }
        let local = matches!(e.mode, Mode::Backup | Mode::Restore);
        let create = matches!(e.mode, Mode::Create | Mode::Backup);
        if local {
            let exporting = e.mode == Mode::Backup;
            if exporting && !e.connected {
                card = card
                    .child(self.cloud_choice("cloud-backup-scope", "备份范围", e.backup_preset,
                        &[(Preset::Basic,"基础"),(Preset::Recommended,"推荐")],
                        |e, preset, _, _| e.backup_preset = preset, cx))
                    .child(self.platform_hint("基础包含外观、面板、收藏、图标、快捷键和轮盘。推荐再加入插件清单和支持的官方插件偏好。",cx));
            }
            card = card
                .child(self.platform_hint(
                    if exporting {
                        "按当前范围备份支持的本机数据，不含云端凭据。备份有独立的口令和恢复密钥。"
                    } else {
                        "先在本机解密并查看可恢复内容，确认选择后才会写入资料库。"
                    },
                    cx,
                ))
                .child(
                    design::actions().child(
                        main_style::button("cloud-file")
                            .outline()
                            .label(if exporting {
                                "选择备份目录"
                            } else {
                                "选择备份文件"
                            })
                            .disabled(self.cloud_busy())
                            .on_click(cx.listener(move |v, _, _, cx| v.cloud_file(exporting, cx))),
                    ),
                )
                .when_some(e.file.as_ref(), |d, path| {
                    d.child(self.platform_hint(path.display().to_string(), cx))
                });
        } else {
            card = card.child(self.cloud_account(e, cx));
            if e.config.credentials.provider == Provider::OneDrive && !self.state.cloud.authorized {
                return card;
            }
            card = card.child(self.platform_hint(
                if create {
                    "创建时仅写入加密空间信息。请设置独立的同步口令，妥善保管口令和恢复密钥。"
                } else {
                    "使用创建空间时的同步口令或恢复密钥在本机解锁。预览不会上传本机数据。"
                },
                cx,
            ));
        }
        card.child(self.cloud_field(
            match e.mode {
                Mode::Join => "同步口令或恢复密钥",
                Mode::Create => "设置同步口令",
                Mode::Backup => "设置备份口令",
                Mode::Restore => "备份口令或恢复密钥",
            },
            &e.password,
        ))
        .when(create, |d| {
            d.child(self.platform_hint("至少 12 个字符，请勿以 LP1- 开头。", cx))
                .child(self.cloud_field("再次输入口令", &e.repeat))
        })
        .child(
            design::actions().child(
                main_style::button("cloud-open")
                    .primary()
                    .label(match e.mode {
                        Mode::Join => "解锁并预览",
                        Mode::Create => "创建空间并预览",
                        Mode::Backup => "导出加密备份",
                        Mode::Restore => "解密并预览",
                    })
                    .disabled(self.cloud_busy() || (local && e.file.is_none()))
                    .on_click(cx.listener(move |v, _, _, cx| v.cloud_connect(create, cx))),
            ),
        )
    }
}
