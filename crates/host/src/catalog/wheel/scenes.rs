use super::{CatalogResult, WheelLayout, app_key};
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const TASKBAR_SCENE: &str = ":taskbar";
pub(crate) const DESKTOP_SCENE: &str = ":desktop";
const BUILTIN_SCENES: [(&str, &str); 3] = [
    ("", "全局"),
    (TASKBAR_SCENE, "任务栏"),
    (DESKTOP_SCENE, "桌面"),
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WheelApp {
    pub exe: String,
    pub name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WheelScene {
    pub id: String,
    pub manual_name: Option<String>,
    /// 顺序即勾选顺序，应用列表的展示顺序与筛选条件不参与命名。
    pub apps: Vec<WheelApp>,
}

impl WheelScene {
    #[cfg(test)]
    pub(crate) fn legacy_app(exe: &str) -> Self {
        Self {
            id: exe.into(),
            manual_name: None,
            apps: vec![WheelApp {
                exe: exe.into(),
                name: exe.into(),
            }],
        }
    }

    pub(crate) fn new(apps: Vec<WheelApp>, manual_name: Option<String>) -> Self {
        Self {
            id: format!(":scene:{}", uuid::Uuid::new_v4()),
            manual_name,
            apps,
        }
    }

    fn builtin_name(&self) -> Option<&'static str> {
        BUILTIN_SCENES
            .iter()
            .find(|(id, _)| *id == self.id)
            .map(|(_, name)| *name)
    }

    pub(crate) fn is_builtin(&self) -> bool {
        self.builtin_name().is_some()
    }

    pub(crate) fn name(&self) -> &str {
        self.manual_name
            .as_deref()
            .or_else(|| self.builtin_name())
            .or_else(|| self.apps.first().map(|app| app.name.as_str()))
            .unwrap_or("")
    }

    fn validate_apps(&self) -> Result<(), String> {
        if self.apps.is_empty() {
            return Err("请至少选择一个关联程序".into());
        }
        let mut keys = BTreeSet::new();
        for app in &self.apps {
            if app.exe.is_empty()
                || app.exe != app_key(&app.exe)
                || app.exe.chars().any(char::is_control)
                || app.name.trim().is_empty()
            {
                return Err("关联程序的进程文件名或名称无效。".into());
            }
            if !keys.insert(&app.exe) {
                return Err(format!("「{}」已在当前场景中。", app.name));
            }
        }
        Ok(())
    }
}

impl Default for WheelLayout {
    fn default() -> Self {
        Self {
            revision: 0,
            scenes: BUILTIN_SCENES
                .into_iter()
                .map(|(id, _)| WheelScene {
                    id: id.into(),
                    manual_name: None,
                    apps: Vec::new(),
                })
                .collect(),
            slots: BTreeMap::new(),
            appearances: BTreeMap::new(),
        }
    }
}

impl WheelLayout {
    pub(crate) fn scene(&self, id: &str) -> Option<&WheelScene> {
        self.scenes.iter().find(|scene| scene.id == id)
    }

    pub(crate) fn scene_for_app(&self, exe: &str) -> &str {
        let key = app_key(exe);
        self.scenes
            .iter()
            .find(|scene| scene.apps.iter().any(|app| app.exe == key))
            .map_or("", |scene| scene.id.as_str())
    }

    pub(crate) fn upsert_scene(&mut self, mut scene: WheelScene) -> Result<(), String> {
        if scene.is_builtin() {
            return Err("内置场景的名称和匹配条件固定。".into());
        }
        scene.validate_apps()?;
        for app in &scene.apps {
            if let Some(other) = self.scenes.iter().find(|other| {
                other.id != scene.id && other.apps.iter().any(|existing| existing.exe == app.exe)
            }) {
                return Err(format!(
                    "「{}」已关联到场景「{}」。",
                    app.name,
                    other.name()
                ));
            }
        }
        scene.manual_name = scene
            .manual_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        if let Some(existing) = self
            .scenes
            .iter_mut()
            .find(|existing| existing.id == scene.id)
        {
            *existing = scene;
        } else {
            self.scenes.push(scene);
        }
        Ok(())
    }

    pub(crate) fn remove_scene(&mut self, id: &str) -> Result<(), String> {
        let scene = self.scene(id).ok_or("场景已移除，请重新载入。")?;
        if scene.is_builtin() {
            return Err("内置场景不可删除。".into());
        }
        self.scenes.retain(|scene| scene.id != id);
        self.slots.remove(id);
        self.appearances.remove(id);
        Ok(())
    }
}

pub(in crate::catalog) fn migrate_scenes(db: &Connection) -> CatalogResult<()> {
    db.execute_batch(
        "CREATE TABLE wheel_scenes(
            id TEXT PRIMARY KEY NOT NULL, position INTEGER UNIQUE NOT NULL,
            manual_name TEXT);
         CREATE TABLE wheel_scene_apps(
            scene_id TEXT NOT NULL REFERENCES wheel_scenes(id) ON DELETE CASCADE,
            position INTEGER NOT NULL, exe TEXT NOT NULL, name TEXT NOT NULL,
            PRIMARY KEY(scene_id, position), UNIQUE(exe));",
    )?;
    for (position, (id, _)) in (0i64..).zip(BUILTIN_SCENES) {
        db.execute(
            "INSERT INTO wheel_scenes VALUES(?1,?2,NULL)",
            params![id, position],
        )?;
    }
    // 旧版每个进程就是一个来源。保留其键，已有绑定和显式清空继续使用原槽号。
    db.execute_batch(
        "INSERT INTO wheel_scenes(id,position)
           SELECT source, 2 + row_number() OVER (ORDER BY source)
             FROM (SELECT DISTINCT source FROM wheel_slots WHERE source <> '');
         INSERT INTO wheel_scene_apps(scene_id,position,exe,name)
           SELECT id,0,id,id FROM wheel_scenes WHERE position >= 3;",
    )?;
    // 原先在桌面、任务栏使用 explorer.exe 的覆盖。将当时的覆盖作为两者的初始值。
    for id in [TASKBAR_SCENE, DESKTOP_SCENE] {
        db.execute(
            "INSERT INTO wheel_slots(source,slot,plugin_id,action_id,config_id,contract)
               SELECT ?1,slot,plugin_id,action_id,config_id,contract FROM wheel_slots
                WHERE source='explorer.exe'",
            [id],
        )?;
    }
    db.execute_batch("PRAGMA user_version=15;")?;
    Ok(())
}

pub(super) fn load(db: &Connection) -> CatalogResult<Vec<WheelScene>> {
    let mut applications = BTreeMap::<String, Vec<WheelApp>>::new();
    let mut q =
        db.prepare("SELECT scene_id,exe,name FROM wheel_scene_apps ORDER BY scene_id,position")?;
    let mut rows = q.query([])?;
    while let Some(row) = rows.next()? {
        applications.entry(row.get(0)?).or_default().push(WheelApp {
            exe: row.get(1)?,
            name: row.get(2)?,
        });
    }
    let mut q = db.prepare("SELECT id,manual_name FROM wheel_scenes ORDER BY position")?;
    let scenes = q
        .query_map([], |row| {
            let id: String = row.get(0)?;
            Ok(WheelScene {
                apps: applications.remove(&id).unwrap_or_default(),
                id,
                manual_name: row.get(1)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(scenes)
}

pub(super) fn save(db: &Connection, layout: &WheelLayout) -> CatalogResult<()> {
    if !layout
        .scenes
        .iter()
        .take(BUILTIN_SCENES.len())
        .map(|scene| scene.id.as_str())
        .eq(BUILTIN_SCENES.iter().map(|(id, _)| *id))
    {
        return Err("内置场景不可删除或重排。".into());
    }
    db.execute("DELETE FROM wheel_scenes", [])?;
    let mut write_scene =
        db.prepare("INSERT INTO wheel_scenes(id,position,manual_name) VALUES(?1,?2,?3)")?;
    let mut write_app =
        db.prepare("INSERT INTO wheel_scene_apps(scene_id,position,exe,name) VALUES(?1,?2,?3,?4)")?;
    for (position, scene) in (0i64..).zip(&layout.scenes) {
        if scene.is_builtin() {
            if scene.manual_name.is_some() || !scene.apps.is_empty() {
                return Err("内置场景的名称和匹配条件固定。".into());
            }
        } else {
            scene.validate_apps()?;
        }
        write_scene.execute(params![scene.id, position, scene.manual_name])?;
        for (index, app) in (0i64..).zip(&scene.apps) {
            write_app.execute(params![scene.id, index, app.exe, app.name])?;
        }
    }
    Ok(())
}
