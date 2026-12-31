//! 任务自定义属性：工作区级定义目录 + 任务上的类型化值。
//!
//! 定义只归档不删除，任务值以定义编号为键存在任务行里，因此改名不会
//! 迁移任务数据；选项值保存选项编号，单选/多选改名也不会破坏历史值。

use crate::error::{CoreError, CoreResult};
use crate::ids::{IssuePropertyId, MemberId, WorkspaceId};
use crate::time::{now_ms, parse_date_ms};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const MAX_ACTIVE_PROPERTIES: usize = 20;
pub const MAX_PROPERTY_OPTIONS: usize = 200;
pub const MAX_PROPERTY_NAME_LEN: usize = 32;
pub const MAX_PROPERTY_DESCRIPTION_LEN: usize = 500;
pub const MAX_PROPERTY_ICON_LEN: usize = 32;
pub const MAX_PROPERTY_TEXT_LEN: usize = 2000;
pub const MAX_PROPERTY_URL_LEN: usize = 2048;
pub const MAX_PROPERTY_LIST_VALUES: usize = 20;
pub const MAX_PROPERTY_SELECT_VALUES: usize = 50;
pub const MAX_PROPERTY_ACTOR_VALUES: usize = 20;
/// 一条任务全部自定义属性值的 JSON 体积上限。
pub const MAX_PROPERTY_BAG_BYTES: usize = 16 * 1024;
/// 筛选里表示「没有值」的保留字符串。
pub const NO_PROPERTY_VALUE: &str = "__none__";
pub const DEFAULT_OPTION_COLOR: &str = "#6b7280";

fn default_option_color() -> String {
    DEFAULT_OPTION_COLOR.to_string()
}

/// 自定义属性类型，对应 Multica 的 11 种字段类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PropertyType {
    Text,
    Number,
    Select,
    MultiSelect,
    Date,
    Checkbox,
    Url,
    Actor,
    MultiActor,
    MultiText,
    MultiUrl,
}

impl PropertyType {
    pub const ALL: [Self; 11] = [
        Self::Text,
        Self::Number,
        Self::Select,
        Self::MultiSelect,
        Self::Date,
        Self::Checkbox,
        Self::Url,
        Self::Actor,
        Self::MultiActor,
        Self::MultiText,
        Self::MultiUrl,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Number => "number",
            Self::Select => "select",
            Self::MultiSelect => "multi_select",
            Self::Date => "date",
            Self::Checkbox => "checkbox",
            Self::Url => "url",
            Self::Actor => "actor",
            Self::MultiActor => "multi_actor",
            Self::MultiText => "multi_text",
            Self::MultiUrl => "multi_url",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Text => "文本",
            Self::Number => "数字",
            Self::Select => "单选",
            Self::MultiSelect => "多选",
            Self::Date => "日期",
            Self::Checkbox => "复选框",
            Self::Url => "URL",
            Self::Actor => "成员",
            Self::MultiActor => "成员列表",
            Self::MultiText => "文本列表",
            Self::MultiUrl => "URL 列表",
        }
    }

    pub fn has_options(&self) -> bool {
        matches!(self, Self::Select | Self::MultiSelect)
    }

    pub fn is_actor(&self) -> bool {
        matches!(self, Self::Actor | Self::MultiActor)
    }

    pub fn is_list(&self) -> bool {
        matches!(self, Self::MultiText | Self::MultiUrl)
    }

    /// 支持按值排序的类型。
    pub fn is_sortable(&self) -> bool {
        matches!(self, Self::Number | Self::Select | Self::Date | Self::Text | Self::Url)
    }
}

impl std::fmt::Display for PropertyType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for PropertyType {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "text" | "string" | "文本" => Ok(Self::Text),
            "number" | "numeric" | "数字" => Ok(Self::Number),
            "select" | "single_select" | "单选" => Ok(Self::Select),
            "multi_select" | "multiselect" | "多选" => Ok(Self::MultiSelect),
            "date" | "日期" => Ok(Self::Date),
            "checkbox" | "check" | "bool" | "boolean" | "复选" | "复选框" => {
                Ok(Self::Checkbox)
            }
            "url" | "link" => Ok(Self::Url),
            "actor" | "member" | "成员" => Ok(Self::Actor),
            "multi_actor" | "multi_member" | "成员列表" => Ok(Self::MultiActor),
            "multi_text" | "multi_string" | "文本列表" => Ok(Self::MultiText),
            "multi_url" | "url_list" | "url列表" | "url 列表" => Ok(Self::MultiUrl),
            other => Err(format!(
                "未知自定义属性类型：{other}（支持 {}）",
                Self::ALL
                    .iter()
                    .map(|t| t.as_str())
                    .collect::<Vec<_>>()
                    .join("/")
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyOption {
    /// 新建选项时可由客户端省略，由 core 在规范化时生成。
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default = "default_option_color")]
    pub color: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyConfig {
    #[serde(default)]
    pub options: Vec<PropertyOption>,
}

impl PropertyConfig {
    pub fn option(&self, id_or_name: &str) -> Option<&PropertyOption> {
        let raw = id_or_name.trim();
        self.options.iter().find(|o| o.id == raw).or_else(|| {
            self.options
                .iter()
                .find(|o| o.name.eq_ignore_ascii_case(raw))
        })
    }

    pub fn option_index(&self, id: &str) -> Option<usize> {
        self.options.iter().position(|o| o.id == id)
    }
}

/// 工作区自定义属性定义。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueProperty {
    pub id: IssuePropertyId,
    pub workspace_id: WorkspaceId,
    pub name: String,
    #[serde(rename = "type")]
    pub property_type: PropertyType,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub config: PropertyConfig,
    #[serde(default)]
    pub position: f64,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub archived_at: Option<i64>,
    /// 有多少条任务设了这个属性（由 service 填充，不落库）。
    #[serde(default)]
    pub usage_count: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

impl IssueProperty {
    pub fn new(
        workspace_id: WorkspaceId,
        name: impl Into<String>,
        property_type: PropertyType,
    ) -> Self {
        let now = now_ms();
        Self {
            id: IssuePropertyId::new(),
            workspace_id,
            name: name.into(),
            property_type,
            description: String::new(),
            icon: String::new(),
            config: PropertyConfig::default(),
            position: 0.0,
            archived: false,
            archived_at: None,
            usage_count: 0,
            created_at: now,
            updated_at: now,
        }
    }

    /// 规范化并校验定义；调用方在写库前调用。
    pub fn normalize_and_validate(&mut self) -> CoreResult<()> {
        self.name = normalize_property_name(&self.name)?;
        self.description = validate_description(&self.description)?;
        self.icon = validate_icon(&self.icon)?;
        self.config = validate_property_config(self.property_type, self.config.clone())?;
        Ok(())
    }
}

fn normalize_property_name(raw: &str) -> CoreResult<String> {
    if raw.chars().any(char::is_control) {
        return Err(CoreError::invalid("属性名不能包含换行、制表符或控制字符"));
    }
    let name = raw.trim();
    if name.is_empty() {
        return Err(CoreError::invalid("属性名不能为空"));
    }
    if name.chars().count() > MAX_PROPERTY_NAME_LEN {
        return Err(CoreError::invalid(format!(
            "属性名最多 {MAX_PROPERTY_NAME_LEN} 个字"
        )));
    }
    let normalized = name.to_lowercase().replace(' ', "_");
    const RESERVED: &[&str] = &[
        "status",
        "priority",
        "assignee",
        "project",
        "parent",
        "stage",
        "label",
        "labels",
        "start_date",
        "due_date",
        "title",
        "description",
        "creator",
        "created_at",
        "updated_at",
        "metadata",
        "properties",
    ];
    if RESERVED.contains(&normalized.as_str()) {
        return Err(CoreError::invalid(format!(
            "属性名「{name}」与内置任务字段冲突"
        )));
    }
    Ok(name.to_string())
}

fn validate_description(raw: &str) -> CoreResult<String> {
    if raw.chars().any(char::is_control) {
        return Err(CoreError::invalid("属性说明不能包含换行、制表符或控制字符"));
    }
    let text = raw.trim();
    if text.chars().count() > MAX_PROPERTY_DESCRIPTION_LEN {
        return Err(CoreError::invalid(format!(
            "属性说明最多 {MAX_PROPERTY_DESCRIPTION_LEN} 个字"
        )));
    }
    Ok(text.to_string())
}

fn validate_icon(raw: &str) -> CoreResult<String> {
    if raw.chars().any(char::is_control) {
        return Err(CoreError::invalid("属性图标不能包含控制字符"));
    }
    let icon = raw.trim();
    if icon.chars().count() > MAX_PROPERTY_ICON_LEN {
        return Err(CoreError::invalid(format!(
            "属性图标最多 {MAX_PROPERTY_ICON_LEN} 个字"
        )));
    }
    Ok(icon.to_string())
}

/// 校验并规范化属性配置。非选项类型保存空配置；选项缺失编号时自动生成。
pub fn validate_property_config(
    property_type: PropertyType,
    mut config: PropertyConfig,
) -> CoreResult<PropertyConfig> {
    if !property_type.has_options() {
        if !config.options.is_empty() {
            return Err(CoreError::invalid(format!(
                "类型 {} 不支持选项",
                property_type.as_str()
            )));
        }
        return Ok(PropertyConfig::default());
    }
    if config.options.is_empty() {
        return Err(CoreError::invalid("单选/多选属性至少需要一个选项"));
    }
    if config.options.len() > MAX_PROPERTY_OPTIONS {
        return Err(CoreError::invalid(format!(
            "一个属性最多 {MAX_PROPERTY_OPTIONS} 个选项"
        )));
    }
    let mut ids = std::collections::HashSet::new();
    let mut names = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(config.options.len());
    for opt in config.options.drain(..) {
        if opt.name.chars().any(char::is_control) {
            return Err(CoreError::invalid("选项名不能包含控制字符"));
        }
        let name = opt.name.trim().to_string();
        if name.is_empty() {
            return Err(CoreError::invalid("选项名不能为空"));
        }
        if name.chars().count() > 64 {
            return Err(CoreError::invalid("选项名最多 64 个字"));
        }
        if !names.insert(name.to_lowercase()) {
            return Err(CoreError::invalid(format!("选项名重复：{name}")));
        }
        let color = normalize_option_color(&opt.color)?;
        let id = opt.id.trim().to_string();
        let id = if id.is_empty() {
            new_option_id()
        } else {
            if id.len() > 64
                || !id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return Err(CoreError::invalid(
                    "选项编号只能包含字母、数字、连字符和下划线，最多 64 个字符",
                ));
            }
            id
        };
        if !ids.insert(id.clone()) {
            return Err(CoreError::invalid(format!("选项编号重复：{id}")));
        }
        out.push(PropertyOption { id, name, color });
    }
    Ok(PropertyConfig { options: out })
}

fn new_option_id() -> String {
    format!(
        "opt_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..16]
    )
}

fn normalize_option_color(raw: &str) -> CoreResult<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(DEFAULT_OPTION_COLOR.to_string());
    }
    let hex = raw.strip_prefix('#').unwrap_or(raw);
    let valid = matches!(hex.len(), 3 | 6) && hex.chars().all(|c| c.is_ascii_hexdigit());
    if !valid {
        return Err(CoreError::invalid("选项颜色格式应为 #RGB 或 #RRGGBB"));
    }
    let hex = if hex.len() == 3 {
        hex.chars().flat_map(|c| [c, c]).collect::<String>()
    } else {
        hex.to_string()
    };
    Ok(format!("#{}", hex.to_ascii_lowercase()))
}

/// 校验一个任务属性值并返回规范化后的 JSON。
///
/// 单选/多选接受选项编号或选项名（按大小写不敏感匹配），返回选项编号；
/// 成员类型要求 `member:<成员编号>`，由上层先把成员名解析成引用。
pub fn validate_property_value(prop: &IssueProperty, raw: &Value) -> CoreResult<Value> {
    if raw.is_null() {
        return Err(CoreError::invalid(
            "属性值不能为 null（要清空请使用清除属性）",
        ));
    }
    match prop.property_type {
        PropertyType::Text => {
            let s = raw
                .as_str()
                .ok_or_else(|| CoreError::invalid("文本属性值必须是字符串"))?;
            Ok(Value::String(validate_text_item(s)?))
        }
        PropertyType::Number => {
            if raw.is_number() {
                Ok(raw.clone())
            } else {
                Err(CoreError::invalid("数字属性值必须是数字"))
            }
        }
        PropertyType::Select => {
            let s = raw
                .as_str()
                .ok_or_else(|| CoreError::invalid("单选属性值必须是选项编号或选项名"))?;
            let opt = prop
                .config
                .option(s)
                .ok_or_else(|| CoreError::invalid(format!("未知选项：{s}")))?;
            Ok(Value::String(opt.id.clone()))
        }
        PropertyType::MultiSelect => {
            let items = raw
                .as_array()
                .ok_or_else(|| CoreError::invalid("多选属性值必须是选项编号数组"))?;
            if items.is_empty() {
                return Err(CoreError::invalid("多选属性值不能是空数组"));
            }
            if items.len() > MAX_PROPERTY_SELECT_VALUES {
                return Err(CoreError::invalid(format!(
                    "多选属性最多选择 {MAX_PROPERTY_SELECT_VALUES} 项"
                )));
            }
            let mut ids = Vec::with_capacity(items.len());
            for item in items {
                let s = item
                    .as_str()
                    .ok_or_else(|| CoreError::invalid("多选属性值必须是选项编号数组"))?;
                let opt = prop
                    .config
                    .option(s)
                    .ok_or_else(|| CoreError::invalid(format!("未知选项：{s}")))?;
                if !ids.contains(&opt.id) {
                    ids.push(opt.id.clone());
                }
            }
            ids.sort_by_key(|id| prop.config.option_index(id).unwrap_or(usize::MAX));
            Ok(json!(ids))
        }
        PropertyType::Date => {
            let s = raw
                .as_str()
                .ok_or_else(|| CoreError::invalid("日期属性值应为 YYYY-MM-DD"))?
                .trim();
            if parse_date_ms(s).is_none() {
                return Err(CoreError::invalid("日期属性值应为 YYYY-MM-DD"));
            }
            Ok(Value::String(s.to_string()))
        }
        PropertyType::Checkbox => {
            let b = raw
                .as_bool()
                .ok_or_else(|| CoreError::invalid("复选框属性值必须是 true 或 false"))?;
            Ok(Value::Bool(b))
        }
        PropertyType::Url => {
            let s = raw
                .as_str()
                .ok_or_else(|| CoreError::invalid("URL 属性值必须是字符串"))?;
            Ok(Value::String(validate_url_item(s)?))
        }
        PropertyType::Actor => {
            let s = raw
                .as_str()
                .ok_or_else(|| CoreError::invalid("成员属性值应为 member:<成员编号>"))?;
            Ok(Value::String(format_actor_ref(parse_actor_ref(s)?)))
        }
        PropertyType::MultiActor => {
            let items = raw
                .as_array()
                .ok_or_else(|| CoreError::invalid("成员列表属性值必须是数组"))?;
            if items.is_empty() {
                return Err(CoreError::invalid("成员列表属性值不能是空数组"));
            }
            if items.len() > MAX_PROPERTY_ACTOR_VALUES {
                return Err(CoreError::invalid(format!(
                    "成员列表最多 {MAX_PROPERTY_ACTOR_VALUES} 人"
                )));
            }
            let mut refs = Vec::with_capacity(items.len());
            for item in items {
                let s = item
                    .as_str()
                    .ok_or_else(|| CoreError::invalid("成员列表属性值必须是字符串数组"))?;
                let parsed = parse_actor_ref(s)?;
                let canonical = format_actor_ref(parsed);
                if !refs.contains(&canonical) {
                    refs.push(canonical);
                }
            }
            Ok(json!(refs))
        }
        PropertyType::MultiText => validate_string_list(raw, MAX_PROPERTY_LIST_VALUES, |s| {
            validate_text_item(s)
        }),
        PropertyType::MultiUrl => validate_string_list(raw, MAX_PROPERTY_LIST_VALUES, |s| {
            validate_url_item(s)
        }),
    }
}

fn validate_text_item(raw: &str) -> CoreResult<String> {
    if raw.trim().is_empty() {
        return Err(CoreError::invalid("属性文本不能为空"));
    }
    if raw.chars().count() > MAX_PROPERTY_TEXT_LEN {
        return Err(CoreError::invalid(format!(
            "属性文本最多 {MAX_PROPERTY_TEXT_LEN} 个字"
        )));
    }
    Ok(raw.to_string())
}

fn validate_url_item(raw: &str) -> CoreResult<String> {
    let s = raw.trim();
    if s.chars().count() > MAX_PROPERTY_URL_LEN {
        return Err(CoreError::invalid(format!(
            "URL 最多 {MAX_PROPERTY_URL_LEN} 个字符"
        )));
    }
    let scheme_end = s.find("://");
    let valid_scheme = matches!(
        scheme_end.map(|i| &s[..i]),
        Some("http") | Some("https")
    );
    let host = scheme_end.map(|i| &s[i + 3..]).unwrap_or("");
    if !valid_scheme
        || host.is_empty()
        || host.starts_with('/')
        || s.chars().any(char::is_whitespace)
    {
        return Err(CoreError::invalid("URL 属性值必须是 http(s) 地址"));
    }
    Ok(s.to_string())
}

fn validate_string_list(
    raw: &Value,
    max: usize,
    item_validator: impl Fn(&str) -> CoreResult<String>,
) -> CoreResult<Value> {
    let items = raw
        .as_array()
        .ok_or_else(|| CoreError::invalid("列表属性值必须是字符串数组"))?;
    if items.is_empty() {
        return Err(CoreError::invalid("列表属性值不能是空数组"));
    }
    if items.len() > max {
        return Err(CoreError::invalid(format!("列表属性最多 {max} 项")));
    }
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let s = item
            .as_str()
            .ok_or_else(|| CoreError::invalid("列表属性值必须是字符串数组"))?;
        let canonical = item_validator(s)?;
        if !out.contains(&canonical) {
            out.push(canonical);
        }
    }
    Ok(json!(out))
}

pub fn parse_actor_ref(raw: &str) -> CoreResult<MemberId> {
    let raw = raw.trim();
    let Some(id) = raw.strip_prefix("member:") else {
        return Err(CoreError::invalid(
            "成员属性值应为 member:<成员编号>（可直接填成员编号或名字）",
        ));
    };
    MemberId::parse(id.trim()).map_err(|_| CoreError::invalid("成员引用里的编号无效"))
}

pub fn format_actor_ref(id: MemberId) -> String {
    format!("member:{id}")
}

// ---------------------------------------------------------------- 筛选

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PropertyFilterOp {
    Contains,
    Gt,
    Gte,
    Lt,
    Lte,
    Before,
    After,
}

impl PropertyFilterOp {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Contains => "contains",
            Self::Gt => "gt",
            Self::Gte => "gte",
            Self::Lt => "lt",
            Self::Lte => "lte",
            Self::Before => "before",
            Self::After => "after",
        }
    }
}

impl std::str::FromStr for PropertyFilterOp {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "contains" | "~=" | "包含" => Ok(Self::Contains),
            "gt" | ">" => Ok(Self::Gt),
            "gte" | ">=" => Ok(Self::Gte),
            "lt" | "<" => Ok(Self::Lt),
            "lte" | "<=" => Ok(Self::Lte),
            "before" | "早于" => Ok(Self::Before),
            "after" | "晚于" => Ok(Self::After),
            other => Err(format!(
                "未知属性筛选操作符：{other}（支持 contains/gt/gte/lt/lte/before/after）"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropertyFilterValue {
    /// 精确匹配（选项名、成员名等在上层解析后传入）。
    Equals(String),
    Operator { op: PropertyFilterOp, value: String },
    /// 属性值为空 / 没有设置。
    None,
}

impl PropertyFilterValue {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Equals(v) => Value::String(v.clone()),
            Self::Operator { op, value } => json!({ "op": op.as_str(), "value": value }),
            Self::None => Value::String(NO_PROPERTY_VALUE.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyFilter {
    pub property_id: IssuePropertyId,
    /// 同一属性内多个条件 OR，不同属性之间 AND。
    pub alternatives: Vec<PropertyFilterValue>,
}

/// 把属性筛选序列化成 `{definition_id: [values]}`，供远程 CLI/HTTP 传输。
pub fn property_filters_json(filters: &[PropertyFilter]) -> Value {
    let mut map = serde_json::Map::new();
    for filter in filters {
        if filter.alternatives.is_empty() {
            continue;
        }
        map.insert(
            filter.property_id.to_string(),
            Value::Array(filter.alternatives.iter().map(PropertyFilterValue::to_json).collect()),
        );
    }
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn property(property_type: PropertyType) -> IssueProperty {
        let mut p = IssueProperty::new(WorkspaceId::new(), "Testing", property_type);
        if property_type.has_options() {
            p.config = PropertyConfig {
                options: vec![
                    PropertyOption {
                        id: String::new(),
                        name: "Critical".into(),
                        color: "#f00".into(),
                    },
                    PropertyOption {
                        id: String::new(),
                        name: "Major".into(),
                        color: "".into(),
                    },
                ],
            };
        }
        p.normalize_and_validate().unwrap();
        p
    }

    #[test]
    fn 类型解析与选项配置规范() {
        assert_eq!("multi-select".parse::<PropertyType>().unwrap(), PropertyType::MultiSelect);
        assert_eq!("multi_url".parse::<PropertyType>().unwrap(), PropertyType::MultiUrl);
        let p = property(PropertyType::Select);
        assert_eq!(p.config.options.len(), 2);
        assert_eq!(p.config.options[0].color, "#ff0000");
        assert_eq!(p.config.options[1].color, DEFAULT_OPTION_COLOR);
        assert!(p.config.options[0].id.starts_with("opt_"));
    }

    #[test]
    fn 非选项类型不能带选项且保留名校验生效() {
        let mut p = IssueProperty::new(WorkspaceId::new(), "Text", PropertyType::Text);
        p.config.options.push(PropertyOption {
            id: "x".into(),
            name: "x".into(),
            color: "#000".into(),
        });
        assert!(p.normalize_and_validate().is_err());
        for name in ["Status", "due date", "labels", "Parent"] {
            let mut p = IssueProperty::new(WorkspaceId::new(), name, PropertyType::Text);
            assert!(p.normalize_and_validate().is_err(), "{name} 应被拒绝");
        }
    }

    #[test]
    fn 值校验覆盖全部类型并规范化() {
        let text = property(PropertyType::Text);
        assert_eq!(validate_property_value(&text, &json!(" hi ")).unwrap(), json!(" hi "));
        assert!(validate_property_value(&text, &json!(" ")).is_err());

        let number = property(PropertyType::Number);
        assert_eq!(validate_property_value(&number, &json!(3.5)).unwrap(), json!(3.5));
        assert!(validate_property_value(&number, &json!("3.5")).is_err());

        let select = property(PropertyType::Select);
        let critical = &select.config.options[0].id;
        assert_eq!(
            validate_property_value(&select, &json!("Critical")).unwrap(),
            json!(critical)
        );
        assert!(validate_property_value(&select, &json!("Other")).is_err());

        let multi = property(PropertyType::MultiSelect);
        assert_eq!(
            validate_property_value(&multi, &json!(["Major", "Critical", "major"])).unwrap(),
            json!([multi.config.options[0].id, multi.config.options[1].id])
        );

        let date = property(PropertyType::Date);
        assert_eq!(
            validate_property_value(&date, &json!("2026-12-31")).unwrap(),
            json!("2026-12-31")
        );
        assert!(validate_property_value(&date, &json!("2026-02-30")).is_err());

        let check = property(PropertyType::Checkbox);
        assert_eq!(validate_property_value(&check, &json!(true)).unwrap(), json!(true));
        assert!(validate_property_value(&check, &json!("true")).is_err());

        let url = property(PropertyType::Url);
        assert_eq!(
            validate_property_value(&url, &json!("https://example.com/a")).unwrap(),
            json!("https://example.com/a")
        );
        assert!(validate_property_value(&url, &json!("ftp://example.com")).is_err());

        let actor = property(PropertyType::Actor);
        let member = MemberId::new();
        assert_eq!(
            validate_property_value(&actor, &json!(format!("member:{member}"))).unwrap(),
            json!(format!("member:{member}"))
        );
        let multi_actor = property(PropertyType::MultiActor);
        let ref1 = format!("member:{member}");
        assert_eq!(
            validate_property_value(&multi_actor, &json!([ref1, ref1])).unwrap(),
            json!([ref1])
        );

        let multi_text = property(PropertyType::MultiText);
        assert_eq!(
            validate_property_value(&multi_text, &json!(["a", "b", "a"])).unwrap(),
            json!(["a", "b"])
        );
        let multi_url = property(PropertyType::MultiUrl);
        assert!(validate_property_value(&multi_url, &json!(["not-a-url"])).is_err());
    }

    #[test]
    fn 属性筛选序列化为查询对象() {
        let property_id = IssuePropertyId::new();
        let filters = vec![PropertyFilter {
            property_id,
            alternatives: vec![
                PropertyFilterValue::Equals("Critical".into()),
                PropertyFilterValue::Operator {
                    op: PropertyFilterOp::Gte,
                    value: "3".into(),
                },
                PropertyFilterValue::None,
            ],
        }];
        assert_eq!(
            property_filters_json(&filters),
            json!({
                property_id.to_string(): [
                    "Critical",
                    {"op": "gte", "value": "3"},
                    NO_PROPERTY_VALUE
                ]
            })
        );
    }
}
