"""Check local Cargo dependencies and feedback boundaries in the Host and official plugins."""
import json
from itertools import chain
from pathlib import Path
import re
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
PLUGINS = ROOT / "plugins"
HOST = ROOT / "crates/host"
PROTOCOL = ROOT / "crates/protocol"
RUNTIME = ROOT / "sdk/runtime"

# Match the two sets of library sources copied by crates/sdk/src/scaffold.rs.
# Checking each copied member catches missing paths even below the entry crate.
UI = ROOT / "crates/ui"
SHARED = {PROTOCOL, ROOT / "crates/ui-lint"}
TEMPLATES = {
    ROOT / "examples/process-plugin": UI,
    **{ROOT / "sdk/examples" / kind: RUNTIME for kind in ("minimal", "action", "ai", "background")},
}


def violation(source, target):
    plugin = target.is_relative_to(PLUGINS)
    if source == HOST and plugin:
        return "ARCH001 Host 不得依赖插件，请将共享接口移入公共库"
    if plugin and source.is_relative_to(PLUGINS) and source != target:
        return "ARCH002 插件不得直接依赖其他插件"
    if source == PROTOCOL and (target == HOST or plugin):
        return "ARCH003 协议层不得依赖 Host 或插件"
    if source == RUNTIME and target not in SHARED:
        return "ARCH004 SDK 运行时的本地依赖须随独立模板分发，仅允许 protocol 和 ui-lint"

    # Reject the edge entering an application, including from a new intermediary.
    if source != HOST and source != target and (target == HOST or plugin):
        return "ARCH005 其他成员不得反向依赖 Host 或插件，请提取共享接口"

    if source in SHARED and target not in SHARED:
        return "ARCH006 五类模板共享的 protocol、ui-lint 只能引用共同随附的本地库"
    if source == UI and target not in SHARED:
        return "ARCH006 窗口模板中的 ui 只能引用随附的 protocol、ui-lint"
    if source in TEMPLATES and target not in SHARED and target != TEMPLATES[source]:
        kind = "window" if TEMPLATES[source] == UI else source.name
        return f"ARCH006 {kind} 模板未分发该本地库，请核对独立工程的复制范围"
    return None


def rust_functions(code):
    """Match simple inherent impls and functions after blanking comments and literals."""
    scopes = []
    for token in re.finditer(r"\bimpl\s+(\w+)\s*\{|\bfn\s+(\w+)\b[^;{]*\{|[{}]", code):
        if token[0] != "}":
            scopes.append(token)
        elif scopes:
            opening = scopes.pop()
            if name := opening[2]:
                owner = scopes[-1][1] if scopes else None
                yield owner, name, opening.start(), code[opening.start():token.end()]


def clipboard_controls(body):
    """The pause action uses a shared button builder. Auto-paste has its own switch."""
    flag = re.search(r"let(\w+)=[^;]*\b\w+\.busy\(\)[^;]*;", body)
    if not flag:
        return False
    control = (
        rf"\.disabled\([^;]*?\b{flag[1]}\b[^;]*?\)\.on_\w+\("
        r"[^;]*?\.clipboard_control_available\([^;]*?\.request_clipboard\("
    )
    button = re.search(r"let(\w+)=\|[^|]+\|\{[^{}]*?" + control, body)
    return (
        button and re.search(rf"\b{button[1]}\([^;()]*Request::Pause\(", body)
        and re.search(control + r"Request::AutoPaste\(", body)
    )


def translation_control(body):
    field = re.search(r"let(\w+)=(?:\w+::)*Field::Translation\((\w+)\);", body)
    if not field:
        return False
    return re.search(
        rf"\.disabled\([^;]*\.page_edits\.saving\(&{field[1]}\)[^;]*\)\.on_change\(",
        body,
    ) and re.search(
        rf"\.save_edit\((?:{field[1]}|(?:\w+::)*Field::Translation\({field[2]}\)),",
        body,
    )


def local_feedback_violations(sources, ui):
    """Check specific action and receipt owners, not unrelated actions in the same file."""
    forms = {
        "manager/update_source.rs": ("ARCH011", "SourceForm", "submit", "settle", "send_dialog"),
        "app_blacklist/add.rs": ("ARCH011", "AddForm", "submit", "settle", "send_dialog"),
        "ai_settings.rs": ("ARCH012", "LibraryWindow", "save_ai", "settle_ai_editor", "send_form"),
        "governance.rs": ("ARCH012", "LibraryWindow", "submit_setting", "settle_setting", "send_form"),
    }
    controls = {
        "clipboard_settings.rs": {
            ("Page", "busy"): ("读取完整的 pending 状态", lambda s: "self.pending.is_some()" in s),
            ("LibraryWindow", "request_clipboard"): ("提交时检查 busy()", lambda s: ".busy()" in s),
            ("LibraryWindow", "clipboard_control_available"): (
                "用 busy() 判断可用性", lambda s: re.search(r"!\w+\.busy\(\)", s),
            ),
            ("LibraryWindow", "clipboard_settings_page"): (
                "按 busy() 禁用暂停记录和自动回贴，并在操作时核对可用性", clipboard_controls,
            ),
        },
        "plugin_settings_body.rs": {
            ("LibraryWindow", "translation_sources_card"): (
                "按保存的翻译来源字段检查 saving 并禁用开关", translation_control,
            ),
        },
        "page_edits.rs": {
            ("LibraryWindow", "save_edit"): (
                "提交时检查字段 saving 状态", lambda s: re.search(r"\.page_edits\.saving\(&\w+\)", s),
            ),
        },
    }
    for file in sorted(forms.keys() | controls.keys()):
        path = ui / file
        functions = {
            (owner, name): (start, body)
            for owner, name, start, body in rust_functions(sources.get(path, ""))
        }
        if file in forms:
            rule, owner, submit, settle, send = forms[file]
            for name, method in ((submit, send), (settle, "form_result")):
                if (owner, name) not in functions:
                    yield path, 0, f"{rule} 未找到 {owner}::{name}，请核对表单反馈入口"
                    continue
                start, body = functions[owner, name]
                if not re.search(rf"\.\s*{method}\s*\(", body) or re.search(
                    r"\.\s*(?:local_error|local_info|page_ack|page_ok|page_feedback)\b", body
                ):
                    yield path, start, f"{rule} {name} 须通过 {method} 处理本表单回执，不得读写页首反馈"
        for (owner, name), (message, check) in controls.get(file, {}).items():
            if (owner, name) not in functions:
                yield path, 0, f"ARCH014 未找到 {owner}::{name}，请核对设置项的待处理状态"
                continue
            start, body = functions[owner, name]
            if not check(re.sub(r"\s+", "", body)):
                yield path, start, f"ARCH014 {name} 须{message}"


RECORDING_CODES = tuple(f'"RECORDING_{stage}_FAILED"' for stage in ("START", "CAPTURE", "FINALIZE", "PREVIEW"))
RECORDING_LITERALS = {'"org.lesportal.screenshot"', '"screenshot.region"', '"_ACK"', *RECORDING_CODES}


def feedback_contracts():
    """Check ordered markers within individual Rust functions at risk of regression."""
    host = HOST / "src"
    ui = host / "library_ui"
    capture = PLUGINS / "screenshot/src"
    scripts = ROOT / "crates/script-editor/src"
    translation = PLUGINS / "translation/src"
    clipboard = PLUGINS / "clipboard/src"
    volume = PLUGINS / "volume/src"
    queue = ui / "topmost_hint/queue.rs"
    return {
        "ARCH015 面板仅在提交受阻时提示，先排除取消，再退出提交分支": {
            ui / "palette.rs": {
                "Palette::await_submit": (
                    ".lower(", "!source.done()", "source.cancel(", "HintKey::PanelSubmit",
                    "return;", "commands.send(",
                ),
            },
        },
        "ARCH016 原处呈现须按执行确认，未显示时保留失败兜底": {
            ui / "palette.rs": {
                "Palette::show_handoff_failure": (".take_panel_failure()", ".reserve(", ".inline_failure=Some("),
                "render": (".inline_failure.take()", "on_next_frame(", "is_window_active()", "receipt.presented()"),
            },
            ui / "feedback.rs": {
                "LibraryWindow::present_ready_results": (
                    "announcement_claimed(", "pending_panel_failure(", "::automatic(", "pending_announcements",
                ),
            },
            capture / "live/record.rs": {
                "Session::close_controls": (
                    "!self.cancelled.", ".displayed_failure.get()==Some(", ".dismiss_recording_error(", ".finish(Err(",
                ),
            },
            host / "session/dispatch.rs": {
                "receive": (
                    "namespace==format!(", "letmutacknowledged=false;",
                    'ifidentity.plugin_id=="org.lesportal.screenshot"&&call.action=="screenshot.region"'
                    "&&call.accepted&&!call.cancelling&&call.interaction.used&&call.interaction.presentation_complete()"
                    '&&letSome(original)=code.strip_suffix("_ACK")&&matches!(original,' + "|".join(RECORDING_CODES) + "){",
                    "code=original.to_owned()", "acknowledged=true", "ExecutionState::Failed{acknowledged,",
                ),
            },
            host / "library/completion.rs": {
                "CompletionTracker::freeze": ("ExecutionState::Failed{acknowledged:true", ".frozen.insert(", "None"),
            },
        },
        "ARCH017 入口恢复建议须根据稳定原因选择": {
            host / "desktop/wheel.rs": {
                "Dispatch::resolve": (
                    "RecvTimeoutError::Timeout", "WheelFailure::ContextPending",
                    "RecvTimeoutError::Disconnected", "WheelFailure::ContextInterrupted",
                ),
            },
            ui / "topmost_hint.rs": {
                "LibraryWindow::wheel_failure": ("matchnotice.kind", "WheelFailure::Submit(", "HintKey::Wheel("),
                "submission_text": (":SubmissionFailure", "SubmissionFailure::BindingChanged"),
            },
        },
        "ARCH018 被动提示须按来源和原因调度，未呈现转摘要，截图前撤下": {
            queue: {
                "Queue::enqueue": (
                    ".reading.as_ref().is_some_and(", ".key==hint.key", "Outcome::Summarize(",
                    ".pending.iter().position(", ".key==hint.key", "Outcome::Summarize(", ".len()>=LIMIT",
                ),
                "Queue::retire": ("attention_presented()", ".dismiss(", ".push_front("),
                "Queue::drain": (
                    "interaction::busy()", "MAX_AGE", ".show_attention(", "Message::Finished(",
                    "Ok(())=>self.reading=Some(", "Err(", "Outcome::Failed(",
                ),
                "settle": (".pending_announcements.remove(", "ifshown{remember(", "if!shown{Summary::add("),
                "install": (
                    "Message::Finished(token,result)", "*active==token", "queue.reading.take()",
                    "Outcome::Failed", "Outcome::Presented", "Message::PanelFinished(",
                    ".pending_announcements.remove(", "ifshown{", "else{", ".action_failure(",
                ),
            },
            ui / "topmost_hint.rs": {
                "LibraryWindow::report_once": ("announcement_claimed(", "ifdelivered{remember(", "automatic("),
            },
            ui / "activity.rs": {"LibraryWindow::task_center": (".hint_summary", ".hint_summary=None")},
        },
        "ARCH019 历史读取成功和失败须共用查询序号，采集异常不触发列表重试": {
            clipboard / "controller.rs": {"Controller::action": ("UiEvent::Listed{execution,seq,result:", ".query(")},
            clipboard / "ui.rs": {
                "HistoryWindow::search": ("ListRead::Loading", "self.seq=", "UiAction::Search{", "seq,"),
                "HistoryWindow::receive": (
                    "UiEvent::Listed{execution,seq,result", "ifexecution==self.execution&&seq==self.seq=>",
                    "matchresult", "ListRead::Failed(", "ListRead::Ready",
                ),
            },
            clipboard / "ui/presentation.rs": {
                "HistoryWindow::feedback": (".seq==", "ListRead::Failed(", ".search(", ".recording_notice"),
            },
        },
        "ARCH020 分享链接须保留已复制步骤，输入改变使旧回调失效": {
            PLUGINS / "smart-search/src/ui.rs": {
                "Search::new": (".revision=", ".share_copied=false", ".plan=recognize(", "PressEnter", ".submit("),
                "Search::submit": ("!self.share_copied", "native::copy(", "self.share_copied=true",
                                   "plan.launch()", "revision!="),
                "Search::failed": ("self.failure=Some(",),
            },
        },
        "ARCH021 共用输入限制须在原文处拦截，重试须核对来源、序号和可恢复性": {
            translation / "ui.rs": {
                "TranslationWindow::set_source": ("input_too_long(", "self.input_error="),
                "TranslationWindow::submit": (".input_error.is_some()", "return;", ".submit_to("),
                "TranslationWindow::submit_to": (".input_error.is_some()", "return;"),
                "TranslationWindow::can_retry": (".input_error.is_none()", ".retryable"),
            },
            translation / "ui/presentation.rs": {
                "TranslationWindow::source_card": (".when_some(self.input_error", "design::feedback_row("),
                "TranslationWindow::result_card": (".can_retry(", ".on_click(", ".same_result(", ".can_retry(", ".submit_to("),
            },
        },
        "ARCH022 慢操作共用延迟并复核归属，录屏须在编码器停止后再显示整理状态": {
            ui / "task_files.rs": {"LibraryWindow::write_file": ("design::feedback_delay(", ".await", "pending.id==")},
            ui / "page_edits.rs": {"LibraryWindow::delayed_save": ("design::feedback_delay(", ".await", "mark_slow(")},
            capture / "media/recording.rs": {
                "Recording::finish": ("self.pause()?", "check_cancel(", "capture_stopped()", "add_recording_input("),
            },
            capture / "live/record.rs": {
                "Controls::capture_stopped": (
                    "design::feedback_delay(", ".await", ".phase==Phase::Finalizing", ".owns_window(", "Phase::Organizing",
                ),
            },
        },
        "ARCH023 识别进度仅归当前操作，取色复制恢复须单独清除错误": {
            capture / "editor.rs": {
                "Overlay::cmd": (".recognizing=None", ".recognizing=Some(", "Rc::ptr_eq(", "&recognition", ".recognizing=None"),
                "Overlay::key": (".color_copy_failed=true", "else{", ".color_copy_failed=false"),
            },
        },
        "ARCH024 脚本新建表单与保存须使用相同字段校验": {
            scripts / "model.rs": {"Script::validate": ("self.issues(false)",)},
            scripts / "ui/editor.rs": {
                "Editor::new_action_issues": (".issues(false)",),
                "Editor::save": ("script.validate()", "Action::Save"),
            },
            scripts / "ui/presentation.rs": {
                "render": ("self.fields.issues=self.new_action_issues(",),
                "Editor::form": (".field_issue(IssueField::Name",),
                "Editor::footer": ("!self.fields.issues.is_empty()",),
            },
        },
        "ARCH025 音量与静音分别核对写入，分组须全部成功": {
            volume / "view.rs": {
                "Control::reconcile": (
                    ".volume_consistent&&self.failed_volume==Some(", "self.failed_volume=None",
                    ".mute_consistent&&self.failed_mute==Some(", "self.failed_mute=None",
                ),
                "MixerView::refresh": (".reconcile(",),
                "MixerView::write": ("Change::Volume(", ".failed_volume=None", "Change::Mute(", ".failed_mute=None"),
            },
            volume / "audio.rs": {
                # A stream that rejected a write must still take part in the group readback.
                "AudioMixer::refresh": (
                    "forsessionin&sessions{", ".GetMasterVolume()", "volume_consistent&=",
                    "!self.failed_volumes.contains(", ".GetMute()", "mute_consistent&=",
                    "volume_writable:writable_volume.is_some()",
                ),
                "AudioMixer::write": ("complete=true", "complete=false", "complete&=", "SetMute("),
            },
        },
    }


def feedback_boundaries(sources):
    """Look only inside the designated function, never in neighbouring handlers."""
    indexed = {}
    for rule, files in feedback_contracts().items():
        for path, contracts in files.items():
            if path not in indexed:
                indexed[path] = {
                    f"{owner}::{name}" if owner else name: (start, re.sub(r"\s+", "", body))
                    for owner, name, start, body in rust_functions(sources.get(path, ""))
                }
            for name, markers in contracts.items():
                start, body = indexed[path].get(name, (0, ""))
                offset = 0
                for marker in markers:
                    pos = body.find(marker, offset)
                    if pos < 0:
                        yield path, start, f"{rule} · {name} 缺少或顺序异常的 {marker[:60]}"
                        break
                    offset = pos + len(marker)

    host = HOST / "src"
    ui = host / "library_ui"
    hint = ui / "topmost_hint.rs"
    queue = ui / "topmost_hint/queue.rs"
    # Platform exceptions are deliberately narrow. The pre-UI startup recovery
    # message cannot use GPUI. Only the tray owner can create native notifications.
    native = (
        (r"\bMessageBoxW\b", {host / "installation/recovery.rs"}),
        (r"\b(?:MessageBox(?:Ex|Indirect)[AW]?|MessageBoxA?|TaskDialog(?:Indirect)?)\b", set()),
        (r"\bShell_NotifyIcon[AW]?\b", {host / "desktop.rs"}),
        (r"\bTransientHint\b", {queue}),
        (r"\.\s*show_notification\s*\(", {hint, ui / "feedback.rs"}),
    )
    for path, code in sources.items():
        for pattern, allowed in native:
            if path not in allowed and (found := re.search(pattern, code)):
                yield path, found.start(), "ARCH026 原生对话框、桌面提醒和系统通知须走指定反馈入口"
        if path in {hint, queue}:
            if found := re.search(r"\.\s*text\s*==|==\s*[\w.]+\.\s*text\b", code):
                yield path, found.start(), "ARCH018 不得按提示文案合并不同来源的失败"
            if found := re.search(r"\breason\s*(?:==|\.\s*(?:starts_with|contains)\s*\()", code):
                yield path, found.start(), "ARCH017 不得从错误描述推断入口失败原因"
        if path == PLUGINS / "smart-search/src/ui.rs":
            for owner, name, start, body in rust_functions(code):
                if (owner, name) == ("Search", "failed") and re.search(r"\.plan\s*=(?!=)", body):
                    yield path, start, "ARCH020 打开失败不得覆盖可重试的识别结果"


def feedback_source(path, source):
    # Keep line numbers but exclude comments, examples and every localized
    # string. Only the recording receipt needs the exact protocol identifiers.
    dispatch = path == HOST / "src/session/dispatch.rs"

    def blank(match):
        if dispatch and match[0] in RECORDING_LITERALS:
            return match[0]
        return " " + "\n" * match[0].count("\n")

    return re.sub(
        r'//[^\n]*|/\*.*?\*/|\b[bc]?r(?P<hashes>#*)".*?"(?P=hashes)|'
        r'"(?:\\.|[^"\\])*"' r"|'(?:\\.|[^'\\])'", blank, source, flags=re.DOTALL,
    )


def feedback_sources():
    roots = [
        HOST / "src", ROOT / "crates/script-editor/src", ROOT / "crates/recording-tool/src",
        ROOT / "crates/translation-preferences/src", *PLUGINS.glob("*/src"),
    ]
    return {
        path: feedback_source(path, path.read_text(encoding="utf-8"))
        for root in roots for path in root.rglob("*.rs")
    }


def task_feedback_violations():
    """Check direct Rust references, not translated strings or visual behavior."""
    ui = HOST / "src/library_ui"
    dispatch = HOST / "src/library/dispatch.rs"
    file_command = r"\bActivityCommand\s*::\s*(?:Export|Deliver|WriteFile)\b"
    page_write = r"\.\s*local_(?:error|info)\s*=(?!=)|\bPageFeedback\s*::\s*Information\b"
    warning = r"\.\s*storage_warning\b"
    file_error = "ARCH007 诊断导出和结果投递须由任务文件模块处理，不得写入通用页首提示"
    warning_error = "ARCH008 任务存储警告须独立展示，不得并入主窗页首提示"
    clear_error = "ARCH009 清理历史须通过任务清理确认模块提交，不能在主窗保留二次确认状态"
    local = r"\.\s*local_(?:error|info)\b"
    task_error = "ARCH010 执行编号复制、结果定位和渠道反馈不得读写主窗页首提示"
    task_methods = {
        "execution_id", "task_result", "reveal_result_file", "retry_error", "retry_feedback",
        "send_feedback_retry", "finish_feedback_retry", "present_results", "present_ready_results",
    }
    sources = feedback_sources()
    warning_seen = False
    for path in (dispatch, ui.with_suffix(".rs"), *ui.rglob("*.rs")):
        code = sources[path]
        checks = []
        if path == dispatch:
            checks.append((rf"\bshow_destination\s*=(?!=)[^;]*?{file_command}", file_error))
            checks.append((r"\bshow_destination\b", "ARCH013 分发层不得用 show_destination 回显保存结果"))
        else:
            # Accept both flat modules and their submodules.
            module = path.with_suffix("")
            if module.is_relative_to(ui / "task_files"):
                checks.append((page_write, file_error))
            else:
                checks.append((file_command, file_error))
            if not module.is_relative_to(ui / "activity/clear_history"):
                checks.append((r"\bActivityCommand\s*::\s*Clear\b", clear_error))
            if module == ui:
                checks.append((r"\bclear_for\s*:", clear_error))
            if module.is_relative_to(ui / "feedback/tasks"):
                checks.append((local, task_error))
            elif module in (ui / "activity", ui / "feedback"):
                for owner, name, start, body in rust_functions(code):
                    if name in task_methods or (owner, name) == ("Reveal", "start"):
                        if match := re.search(local, body):
                            line = code.count("\n", 0, start + match.start()) + 1
                            yield f"{path.relative_to(ROOT).as_posix()}:{line} {task_error}"
            if module.is_relative_to(ui / "page_edits"):
                checks.append((local, "ARCH013 独立保存失败须归属字段，不得读写主窗页首提示"))
                checks.append((
                    r"\.\s*lines\s*\(\s*\)\s*\.\s*any\s*\(\s*\|\s*(\w+)\s*\|\s*\1\s*==",
                    "ARCH013 独立保存错误不得按提示文字逐行去重",
                ))
            if re.search(warning, code):
                warning_seen = True
                if module.is_relative_to(ui / "shell"):
                    checks.append((warning, warning_error))
        for pattern, message in checks:
            if match := re.search(pattern, code):
                line = code.count("\n", 0, match.start()) + 1
                yield f"{path.relative_to(ROOT).as_posix()}:{line} {message}"
    if not warning_seen:
        yield f"{ui.relative_to(ROOT).as_posix()} {warning_error}"
    for path, offset, message in chain(local_feedback_violations(sources, ui), feedback_boundaries(sources)):
        line = sources.get(path, "").count("\n", 0, offset) + 1
        yield f"{path.relative_to(ROOT).as_posix()}:{line} {message}"


def main():
    try:
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1", "--offline", "--locked", "--no-deps"],
            cwd=ROOT,
        ))
    except (OSError, subprocess.CalledProcessError, ValueError) as error:
        sys.exit(f"无法读取 Cargo 工作区元数据：{error}")

    members = set(metadata["workspace_members"])
    packages = {
        Path(pkg["manifest_path"]).resolve().parent: pkg
        for pkg in metadata["packages"] if pkg["id"] in members
    }
    required = {HOST, *SHARED, *TEMPLATES, *TEMPLATES.values()}
    missing = required - packages.keys()
    if missing:
        sys.exit("缺少工作区成员：" + ", ".join(str(path) for path in sorted(missing)))

    errors = []
    for source, package in packages.items():
        # Cargo expands workspace inheritance, renames and target-specific declarations.
        for dep in package["dependencies"]:
            if not dep.get("path"):
                continue
            target = Path(dep["path"]).resolve()
            reason = violation(source, target)
            if reason:
                name = dep["name"]
                if dep["rename"]:
                    name += f" as {dep['rename']}"
                location = target.relative_to(ROOT) if target.is_relative_to(ROOT) else target
                errors.append(
                    f"{source.relative_to(ROOT).as_posix()}/Cargo.toml "
                    f"[{dep['kind'] or 'normal'}, {dep['target'] or 'all'}] "
                    f"{name} ({location.as_posix()})：{reason}"
                )
    errors.extend(task_feedback_violations())
    if errors:
        sys.exit("\n".join(sorted(errors)))
    print(f"架构依赖及主程序和官方插件反馈检查通过，{len(packages)} 个工作区成员，{len(TEMPLATES)} 类 SDK 模板。")


if __name__ == "__main__":
    main()
