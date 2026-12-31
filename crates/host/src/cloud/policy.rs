use super::{Config, Direction, Frequency, Item, Preset, Result, Row};

impl Config {
    pub(super) fn validate(&self) -> Result<()> {
        if self.frequency == Frequency::Custom
            && (!(1..=600).contains(&self.delay_secs) || !(1..=1440).contains(&self.poll_mins))
        {
            return Err("自定义延迟限 1～600 秒，检查间隔限 1～1440 分钟。".into());
        }
        Ok(())
    }

    pub(super) fn redacted(&self) -> Self {
        let mut config = self.clone();
        config.credentials.secret = String::new();
        config
    }

    pub(super) fn scope(&self, item: &Item) -> (Row, Direction) {
        let key = item.key();
        let group = format!("{}/{}", item.owner, item.category);
        let owner = match item.owner.as_str() {
            "host" => "平台",
            "org.lesportal.quick-preview" => "快速预览",
            "org.lesportal.smart-search" => "智能搜索",
            "org.lesportal.translation" => "翻译",
            _ => "未支持的插件",
        };
        let category = match (item.owner.as_str(), item.category.as_str()) {
            ("host", "appearance") => "外观",
            ("host", "panel") => "命令面板",
            ("host", "favorites") => "收藏",
            ("host", "icons") => "图标",
            ("host", "wheel") => "轮盘",
            ("host", "shortcuts") => "快捷键",
            ("host", "plugins") => "插件清单",
            (
                "org.lesportal.quick-preview"
                | "org.lesportal.smart-search"
                | "org.lesportal.translation",
                "preferences",
            ) => "普通偏好",
            _ => "不支持",
        };
        let sensitive = item.owner == "org.lesportal.smart-search"
            || matches!(item.category.as_str(), "shortcuts" | "wheel");
        let mut row = Row {
            key,
            group,
            owner: item.owner.clone(),
            owner_label: owner.into(),
            category: category.into(),
            label: item.label.clone(),
            blocked: category == "不支持",
            sensitive,
            ..Default::default()
        };
        let direction = self.row_direction(&row);
        row.selected = direction != Direction::Off;
        (row, direction)
    }
    pub(crate) fn row_direction(&self, item: &Row) -> Direction {
        let group = &item.group;
        let key = &item.key;
        let explicit = self.rules.contains_key(group)
            || self.rules.contains_key(&item.owner)
            || self.included.contains(key);
        let preset = match self.preset {
            Preset::Custom => false,
            Preset::Basic => item.owner == "host" && group != "host/plugins",
            _ => true,
        };
        let mut direction = self.direction;
        for id in [&item.owner, group] {
            if direction != Direction::Off
                && let Some(d) = self.rules.get(id)
            {
                direction = *d;
            }
        }
        if item.blocked
            || (!preset && !explicit)
            || self.excluded.contains(key)
            || (self.selected_only.contains(group) && !self.included.contains(key))
        {
            direction = Direction::Off;
        }
        direction
    }
}
