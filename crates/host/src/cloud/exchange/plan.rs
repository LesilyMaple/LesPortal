use super::{Direction, Plan, Row, Space};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Op {
    Ignore,
    Same,
    Send,
    Receive,
    Decide,
}

impl Plan {
    pub(super) fn classify(&self, space: &Space, key: &str, interactive: bool) -> (Op, Row, bool) {
        let local = self.local.get(key);
        let versions = self.heads.get(key).map(Vec::as_slice).unwrap_or_default();
        let remote = versions.first();
        let item = local
            .or_else(|| remote.map(|v| &v.meta))
            .expect("union of keys");
        let (mut row, dir) = space.config.scope(item);
        let base = space.history.base.get(key);
        let hash = local.map(|item| item.hash());
        let divergent = versions
            .iter()
            .any(|v| Some(&v.hash) != remote.map(|r| &r.hash));
        let (op, message) = match (hash.as_ref(), remote) {
            _ if dir == Direction::Off => (Op::Ignore, "不参与同步"),
            _ if !interactive
                && item.category == "preferences"
                && (space.history.revoked.contains(&row.owner)
                    || (!space.config.auto_official
                        && !space.history.approved.contains(&row.group))) =>
            {
                (Op::Ignore, "新增插件，请预览并确认")
            }
            (None, _) if base.is_some() => (Op::Ignore, "本机已移除，云端保留"),
            (Some(_), _) if divergent => (Op::Decide, "云端有多个并行版本，可保留本机或跳过"),
            (None, _) if divergent => (Op::Ignore, "云端有多个并行版本，已保留全部版本"),
            (Some(l), Some(r)) if l == &r.hash => (Op::Same, "已一致"),
            (Some(_), None) if base.is_some() => (Op::Ignore, "未找到原云端版本，暂停此项"),
            (Some(_), None) => (Op::Send, "将上传"),
            (None, Some(_)) => (Op::Receive, "将添加到本机"),
            (Some(_), Some(r)) if base == Some(&r.hash) => (Op::Send, "将上传本机修改"),
            (Some(l), Some(_)) if base == Some(l) => (Op::Receive, "将应用云端修改"),
            _ => (Op::Decide, "两端内容不同，默认保留双方"),
        };
        let (op, message) = match op {
            Op::Receive if dir == Direction::Upload => (Op::Ignore, "仅上传，忽略云端更新"),
            Op::Send if dir == Direction::Download => (Op::Ignore, "仅下载，保留本机修改"),
            Op::Receive if !interactive && row.sensitive => {
                (Op::Ignore, "需要重新预览并确认后才能应用")
            }
            _ => (op, message),
        };
        row.conflict = op == Op::Decide;
        row.parallel = divergent;
        row.has_history = remote.is_some();
        row.status = message.into();
        if let Some(r) = remote
            && r.meta.label != item.label
            && matches!(op, Op::Receive | Op::Decide)
        {
            row.status.push_str(&format!(" · 云端 {}", r.meta.label));
        }
        let read = op == Op::Receive
            || (interactive && op == Op::Decide && dir != Direction::Upload && !divergent);
        (op, row, read)
    }
}
