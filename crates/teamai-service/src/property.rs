//! 自定义属性的业务编排：定义目录、任务值、筛选解析与排序解析。

use crate::{ServiceError, ServiceResult, Team};
use serde_json::{Map, Value, json};
use teamai_core::ids::{IssuePropertyId, MemberId};
use teamai_core::issue::{ActivityKind, Issue};
use teamai_core::org::Member;
use teamai_core::property::{
    IssueProperty, MAX_ACTIVE_PROPERTIES, MAX_PROPERTY_BAG_BYTES, MAX_PROPERTY_TEXT_LEN,
    MAX_PROPERTY_URL_LEN, NO_PROPERTY_VALUE, PropertyFilter, PropertyFilterOp, PropertyFilterValue,
    PropertyType, format_actor_ref, validate_property_value,
};
use teamai_core::time::parse_date_ms;
use teamai_store::{IssueFilter, IssueSort};

fn now() -> i64 {
    teamai_core::time::now_ms()
}

impl Team {
    /// 属性定义目录。默认只返回启用中的定义；`include_archived` 用于设置页和清理。
    pub fn properties(&self, include_archived: bool) -> ServiceResult<Vec<IssueProperty>> {
        let mut props = self
            .store()
            .list_properties(self.workspace().id, include_archived)?;
        self.attach_property_usage(&mut props)?;
        Ok(props)
    }

    pub fn property(&self, id: IssuePropertyId) -> ServiceResult<IssueProperty> {
        let prop = self
            .store()
            .get_property(id)?
            .ok_or_else(|| ServiceError::not_found("自定义属性", id))?;
        if prop.workspace_id != self.workspace().id {
            return Err(ServiceError::not_found("自定义属性", id));
        }
        Ok(prop)
    }

    /// 按编号或名字（大小写不敏感）找属性；存在同名时优先编号。
    pub fn property_by_ref(&self, raw: &str) -> ServiceResult<IssueProperty> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(ServiceError::invalid("属性编号或名字不能为空"));
        }
        if let Ok(id) = raw.parse::<IssuePropertyId>()
            && let Some(prop) = self.store().get_property(id)?
            && prop.workspace_id == self.workspace().id
        {
            return Ok(prop);
        }
        let props = self
            .store()
            .list_properties(self.workspace().id, true)?;
        props
            .into_iter()
            .find(|p| p.name.eq_ignore_ascii_case(raw))
            .ok_or_else(|| ServiceError::invalid(format!("找不到自定义属性：{raw}")))
    }

    pub fn create_property(&self, mut prop: IssueProperty) -> ServiceResult<IssueProperty> {
        prop.workspace_id = self.workspace().id;
        prop.archived = false;
        prop.archived_at = None;
        prop.usage_count = 0;
        prop.normalize_and_validate()?;
        let all = self
            .store()
            .list_properties(self.workspace().id, true)?;
        if all
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(&prop.name))
        {
            return Err(ServiceError::invalid(format!(
                "已存在同名自定义属性：{}",
                prop.name
            )));
        }
        if self.store().count_active_properties(self.workspace().id)?
            >= MAX_ACTIVE_PROPERTIES as i64
        {
            return Err(ServiceError::invalid(format!(
                "一个工作区最多只能有 {MAX_ACTIVE_PROPERTIES} 个启用中的自定义属性，请先归档不用的属性"
            )));
        }
        prop.position = self
            .store()
            .next_property_position(self.workspace().id)?;
        let now = now();
        prop.created_at = now;
        prop.updated_at = now;
        self.store().insert_property(&prop)?;
        Ok(prop)
    }

    /// 更新定义（类型不可改）。选项按名字保留原编号，避免任务值失联；
    /// 仍在被任务使用的选项不允许移除。
    pub fn update_property(&self, mut prop: IssueProperty) -> ServiceResult<IssueProperty> {
        let existing = self.property(prop.id)?;
        if prop.property_type != existing.property_type {
            return Err(ServiceError::invalid("自定义属性的类型不可修改"));
        }
        prop.workspace_id = self.workspace().id;
        for opt in &mut prop.config.options {
            if opt.id.trim().is_empty()
                && let Some(old) = existing.config.option(&opt.name)
            {
                opt.id = old.id.clone();
            }
        }
        prop.normalize_and_validate()?;
        let all = self
            .store()
            .list_properties(self.workspace().id, true)?;
        if all
            .iter()
            .any(|p| p.id != prop.id && p.name.eq_ignore_ascii_case(&prop.name))
        {
            return Err(ServiceError::invalid(format!(
                "已存在同名自定义属性：{}",
                prop.name
            )));
        }
        let removed: Vec<_> = existing
            .config
            .options
            .iter()
            .filter(|old| !prop.config.options.iter().any(|new| new.id == old.id))
            .cloned()
            .collect();
        if !removed.is_empty() {
            let issues = self.store().list_issues(
                self.workspace().id,
                &IssueFilter::default(),
            )?;
            let in_use: Vec<String> = removed
                .iter()
                .filter(|old| {
                    issues.iter().any(|issue| {
                        issue
                            .properties
                            .get(&existing.id)
                            .is_some_and(|value| value_uses_option(value, &old.id))
                    })
                })
                .map(|old| old.name.clone())
                .collect();
            if !in_use.is_empty() {
                return Err(ServiceError::invalid(format!(
                    "这些选项仍被任务使用，不能移除：{}；请先清空或修改对应任务值",
                    in_use.join("、")
                )));
            }
        }
        prop.position = existing.position;
        prop.archived = existing.archived;
        prop.archived_at = existing.archived_at;
        prop.created_at = existing.created_at;
        prop.updated_at = now();
        prop.usage_count = existing.usage_count;
        self.store().update_property(&prop)?;
        Ok(prop)
    }

    pub fn set_property_archived(
        &self,
        id: IssuePropertyId,
        archived: bool,
    ) -> ServiceResult<IssueProperty> {
        let mut prop = self.property(id)?;
        if prop.archived == archived {
            return Ok(prop);
        }
        if !archived
            && self.store().count_active_properties(self.workspace().id)?
                >= MAX_ACTIVE_PROPERTIES as i64
        {
            return Err(ServiceError::invalid(format!(
                "一个工作区最多只能有 {MAX_ACTIVE_PROPERTIES} 个启用中的自定义属性，请先归档其他属性"
            )));
        }
        prop.archived = archived;
        prop.archived_at = archived.then(now);
        prop.updated_at = now();
        self.store().update_property(&prop)?;
        Ok(prop)
    }

    /// 设置任务的某个属性值，返回更新后的任务。
    pub fn set_issue_property(
        &self,
        issue_id: teamai_core::ids::IssueId,
        property_id: IssuePropertyId,
        raw: Value,
    ) -> ServiceResult<Issue> {
        let mut issue = self.issue(issue_id)?;
        let prop = self.property(property_id)?;
        if prop.archived {
            return Err(ServiceError::invalid(format!(
                "属性「{}」已归档，不能再接收新值",
                prop.name
            )));
        }
        let value = self.normalize_issue_property_value(&prop, raw)?;
        let mut bag = issue.properties.clone();
        bag.insert(prop.id, value);
        let size = serde_json::to_vec(&bag)
            .map_err(|e| ServiceError::invalid(format!("序列化属性值失败：{e}")))?
            .len();
        if size > MAX_PROPERTY_BAG_BYTES {
            return Err(ServiceError::invalid(
                "这条任务的自定义属性总值超过 16KB 上限",
            ));
        }
        issue.properties = bag;
        issue.updated_at = now();
        self.store().update_issue(&issue)?;
        self.record_property_changed(&issue, &prop, false)?;
        self.publish_updated(issue.id)?;
        self.issue(issue_id)
    }

    pub fn clear_issue_property(
        &self,
        issue_id: teamai_core::ids::IssueId,
        property_id: IssuePropertyId,
    ) -> ServiceResult<Issue> {
        let mut issue = self.issue(issue_id)?;
        let prop = self.property(property_id)?;
        let Some(_) = issue.properties.remove(&prop.id) else {
            return Ok(issue);
        };
        issue.updated_at = now();
        self.store().update_issue(&issue)?;
        self.record_property_changed(&issue, &prop, true)?;
        self.publish_updated(issue.id)?;
        self.issue(issue_id)
    }

    /// 把用户输入规范化成可存储的值：成员名/编号先解析成 `member:<id>`，
    /// 再交给 core 做类型校验。
    pub fn normalize_issue_property_value(
        &self,
        prop: &IssueProperty,
        raw: Value,
    ) -> ServiceResult<Value> {
        let normalized = match prop.property_type {
            PropertyType::Actor => {
                let token = raw
                    .as_str()
                    .ok_or_else(|| ServiceError::invalid("成员属性值必须是成员名字或编号"))?;
                let members = self.members()?;
                Value::String(
                    resolve_actor_token_in(&members, token)
                        .map_err(ServiceError::invalid)?,
                )
            }
            PropertyType::MultiActor => {
                let members = self.members()?;
                let items = raw.as_array().ok_or_else(|| {
                    ServiceError::invalid("成员列表属性值必须是成员名字或编号数组")
                })?;
                let mut refs = Vec::with_capacity(items.len());
                for item in items {
                    let token = item.as_str().ok_or_else(|| {
                        ServiceError::invalid("成员列表属性值必须是字符串数组")
                    })?;
                    refs.push(Value::String(
                        resolve_actor_token_in(&members, token)
                            .map_err(ServiceError::invalid)?,
                    ));
                }
                Value::Array(refs)
            }
            _ => raw,
        };
        validate_property_value(prop, &normalized).map_err(ServiceError::from)
    }

    /// 解析 `{属性: [值或 {op,value}]}`，返回 store 可用的筛选列表。
    pub fn property_filters_from_json(&self, raw: &Value) -> ServiceResult<Vec<PropertyFilter>> {
        let props = self
            .store()
            .list_properties(self.workspace().id, true)?;
        let members = self.members()?;
        resolve_property_filters(&props, &members, raw).map_err(ServiceError::invalid)
    }

    /// 解析 `sort=property:<名字或编号>`，普通排序交给 [`IssueSort::parse`]。
    pub fn resolve_issue_sort(&self, raw: &str) -> ServiceResult<IssueSort> {
        let raw = raw.trim();
        if raw.starts_with("property:") {
            let props = self
                .store()
                .list_properties(self.workspace().id, true)?;
            return resolve_property_sort(&props, raw).map_err(ServiceError::invalid);
        }
        IssueSort::parse(raw).ok_or_else(|| {
            ServiceError::invalid(format!(
                "排序方式无效：{raw}（支持 board/priority/due/created/updated 或 property:<属性名>）"
            ))
        })
    }

    fn attach_property_usage(&self, props: &mut [IssueProperty]) -> ServiceResult<()> {
        if props.is_empty() {
            return Ok(());
        }
        let issues = self.store().list_issues(
            self.workspace().id,
            &IssueFilter::default(),
        )?;
        for prop in props {
            prop.usage_count = issues
                .iter()
                .filter(|issue| issue.properties.contains_key(&prop.id))
                .count() as i64;
        }
        Ok(())
    }

    fn record_property_changed(
        &self,
        issue: &Issue,
        prop: &IssueProperty,
        cleared: bool,
    ) -> ServiceResult<()> {
        self.record(
            issue.id,
            ActivityKind::PropertyChanged {
                property: prop.id,
                name: prop.name.clone(),
                cleared,
            },
        )
    }
}

fn value_uses_option(value: &Value, option_id: &str) -> bool {
    match value {
        Value::String(s) => s == option_id,
        Value::Array(items) => items
            .iter()
            .any(|item| item.as_str().is_some_and(|s| s == option_id)),
        _ => false,
    }
}

/// 把筛选 JSON 解析成 store 可用的筛选条件。属性可用编号或名字引用，
/// 值里出现的选项、成员等引用在这一步统一规范化成存储形式。
pub fn resolve_property_filters(
    properties: &[IssueProperty],
    members: &[Member],
    raw: &Value,
) -> Result<Vec<PropertyFilter>, String> {
    let Some(object) = raw.as_object() else {
        return Err("properties 必须是 JSON 对象 {属性: [值...]}".into());
    };
    let mut filters = Vec::with_capacity(object.len());
    for (reference, values) in object {
        let prop = resolve_property_ref(properties, reference)?;
        let Some(values) = values.as_array() else {
            return Err(format!(
                "属性「{}」的筛选值必须是数组",
                prop.name
            ));
        };
        if values.len() > 50 {
            return Err(format!(
                "属性「{}」的筛选不能超过 50 个值",
                prop.name
            ));
        }
        let mut alternatives = Vec::with_capacity(values.len());
        for item in values {
            let parsed = parse_property_filter_value(members, prop, item)?;
            if !alternatives.contains(&parsed) {
                alternatives.push(parsed);
            }
        }
        if !alternatives.is_empty() {
            filters.push(PropertyFilter {
                property_id: prop.id,
                alternatives,
            });
        }
    }
    Ok(filters)
}

fn resolve_property_ref<'a>(
    properties: &'a [IssueProperty],
    reference: &str,
) -> Result<&'a IssueProperty, String> {
    let reference = reference.trim();
    if reference.is_empty() {
        return Err("属性筛选缺少属性名".into());
    }
    if let Ok(id) = reference.parse::<IssuePropertyId>()
        && let Some(prop) = properties.iter().find(|p| p.id == id)
    {
        return Ok(prop);
    }
    properties
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(reference))
        .ok_or_else(|| format!("找不到自定义属性：{reference}"))
}

fn resolve_property_sort(
    properties: &[IssueProperty],
    raw: &str,
) -> Result<IssueSort, String> {
    let reference = raw
        .strip_prefix("property:")
        .ok_or_else(|| format!("不是属性排序：{raw}"))?
        .trim();
    let prop = resolve_property_ref(properties, reference)?;
    if prop.archived {
        return Err(format!("属性「{}」已归档，不能用于排序", prop.name));
    }
    if !prop.property_type.is_sortable() {
        return Err(format!(
            "属性「{}」的类型 {} 不支持排序（支持数字、单选、日期、文本、URL）",
            prop.name,
            prop.property_type.label()
        ));
    }
    Ok(IssueSort::Property(prop.id))
}

fn resolve_actor_token_in(members: &[Member], raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    let explicit = raw.strip_prefix("member:").map(str::trim).unwrap_or(raw);
    if explicit.is_empty() {
        return Err("成员属性值不能为空".into());
    }
    if let Ok(id) = MemberId::parse(explicit) {
        return members
            .iter()
            .find(|m| m.id == id && !m.is_agent())
            .map(|m| format_actor_ref(m.id))
            .ok_or_else(|| {
                format!("找不到工作区成员：{raw}（成员属性只接受真人成员）")
            });
    }
    if let Some(member) = members.iter().find(|m| {
        !m.is_agent()
            && (m.name.eq_ignore_ascii_case(explicit)
                || m.email
                    .as_deref()
                    .is_some_and(|email| email.eq_ignore_ascii_case(explicit)))
    }) {
        return Ok(format_actor_ref(member.id));
    }
    Err(format!(
        "找不到工作区成员：{raw}（成员属性只接受真人成员）"
    ))
}

fn parse_property_filter_value(
    members: &[Member],
    prop: &IssueProperty,
    raw: &Value,
) -> Result<PropertyFilterValue, String> {
    match raw {
        Value::String(text) => {
            let text = text.trim();
            if text.is_empty() {
                return Err(format!("属性「{}」的筛选值不能为空", prop.name));
            }
            if text == NO_PROPERTY_VALUE {
                return Ok(PropertyFilterValue::None);
            }
            normalize_property_equals(members, prop, text).map(PropertyFilterValue::Equals)
        }
        Value::Object(object) => {
            let op_raw = object
                .get("op")
                .and_then(Value::as_str)
                .ok_or_else(|| "属性筛选对象必须有字符串 op".to_string())?;
            let value = object
                .get("value")
                .and_then(Value::as_str)
                .ok_or_else(|| "属性筛选对象必须有字符串 value".to_string())?;
            let op: PropertyFilterOp = op_raw.parse()?;
            let value = value.trim();
            if value.is_empty() {
                return Err(format!("属性「{}」的筛选比较值不能为空", prop.name));
            }
            let value = match op {
                PropertyFilterOp::Contains => {
                    if !matches!(
                        prop.property_type,
                        PropertyType::Text
                            | PropertyType::Url
                            | PropertyType::MultiText
                            | PropertyType::MultiUrl
                    ) {
                        return Err(format!(
                            "属性「{}」的类型 {} 不支持 contains 筛选",
                            prop.name,
                            prop.property_type.label()
                        ));
                    }
                    if value.chars().count() > MAX_PROPERTY_TEXT_LEN {
                        return Err(format!(
                            "属性筛选值最多 {MAX_PROPERTY_TEXT_LEN} 个字"
                        ));
                    }
                    value.to_string()
                }
                PropertyFilterOp::Gt
                | PropertyFilterOp::Gte
                | PropertyFilterOp::Lt
                | PropertyFilterOp::Lte => {
                    if prop.property_type != PropertyType::Number {
                        return Err(format!(
                            "属性「{}」的类型 {} 不支持数值比较",
                            prop.name,
                            prop.property_type.label()
                        ));
                    }
                    normalize_finite_number(value)?
                }
                PropertyFilterOp::Before | PropertyFilterOp::After => {
                    if prop.property_type != PropertyType::Date {
                        return Err(format!(
                            "属性「{}」的类型 {} 不支持日期比较",
                            prop.name,
                            prop.property_type.label()
                        ));
                    }
                    if parse_date_ms(value).is_none() {
                        return Err(format!(
                            "属性「{}」的日期比较值应为 YYYY-MM-DD",
                            prop.name
                        ));
                    }
                    value.to_string()
                }
            };
            Ok(PropertyFilterValue::Operator { op, value })
        }
        _ => Err(format!(
            "属性「{}」的筛选值必须是字符串或 {{op, value}} 对象",
            prop.name
        )),
    }
}

fn normalize_finite_number(raw: &str) -> Result<String, String> {
    let number: f64 = raw
        .trim()
        .parse()
        .map_err(|_| format!("属性筛选值不是有效数字：{raw}"))?;
    if !number.is_finite() {
        return Err(format!("属性筛选值必须是有限数字：{raw}"));
    }
    Ok(number.to_string())
}

fn normalize_property_equals(
    members: &[Member],
    prop: &IssueProperty,
    raw: &str,
) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(format!("属性「{}」的筛选值不能为空", prop.name));
    }
    match prop.property_type {
        PropertyType::Select | PropertyType::MultiSelect => prop
            .config
            .option(raw)
            .map(|option| option.id.clone())
            .ok_or_else(|| {
                format!(
                    "属性「{}」没有选项：{raw}",
                    prop.name
                )
            }),
        PropertyType::Actor | PropertyType::MultiActor => {
            resolve_actor_token_in(members, raw)
        }
        PropertyType::Checkbox => match raw.to_ascii_lowercase().as_str() {
            "true" => Ok("true".into()),
            "false" => Ok("false".into()),
            _ => Err(format!(
                "属性「{}」的筛选值应为 true 或 false",
                prop.name
            )),
        },
        PropertyType::Number => normalize_finite_number(raw),
        PropertyType::Date => {
            if parse_date_ms(raw).is_none() {
                return Err(format!(
                    "属性「{}」的筛选值应为 YYYY-MM-DD",
                    prop.name
                ));
            }
            Ok(raw.to_string())
        }
        PropertyType::Url | PropertyType::MultiUrl => {
            if raw.chars().count() > MAX_PROPERTY_URL_LEN {
                return Err(format!(
                    "属性筛选 URL 最多 {MAX_PROPERTY_URL_LEN} 个字符"
                ));
            }
            let mut probe = prop.clone();
            probe.property_type = PropertyType::Url;
            validate_property_value(&probe, &json!(raw))
                .map(|value| value.as_str().unwrap_or(raw).to_string())
                .map_err(|e| e.to_string())
        }
        PropertyType::Text | PropertyType::MultiText => {
            if raw.chars().count() > MAX_PROPERTY_TEXT_LEN {
                return Err(format!(
                    "属性筛选值最多 {MAX_PROPERTY_TEXT_LEN} 个字"
                ));
            }
            Ok(raw.to_string())
        }
    }
}

/// 把 `--property` 这种 CLI 写法里的 `Name=Value` / `Name>=Value` 解析成筛选值。
/// 供 CLI 与 MCP 共用，返回值可直接放进 `{"属性": [..]}` 的数组。
pub fn parse_property_cli_filter(raw: &str) -> Result<Value, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("属性筛选不能为空".into());
    }
    let operators = ["~=", ">=", "<=", ">", "<", "="];
    for op in operators {
        if let Some((name, value)) = raw.split_once(op) {
            let name = name.trim();
            let value = value.trim();
            if name.is_empty() {
                return Err(format!("属性筛选缺少属性名：{raw}"));
            }
            if op == "=" {
                return Ok(json!({ name: [value] }));
            }
            if value.is_empty() {
                return Err(format!("属性筛选「{name}」缺少值"));
            }
            let server_op = match op {
                "~=" => "contains",
                ">=" => "gte",
                "<=" => "lte",
                ">" => "gt",
                "<" => "lt",
                _ => unreachable!(),
            };
            return Ok(json!({ name: [{ "op": server_op, "value": value }] }));
        }
    }
    Err(format!(
        "属性筛选格式应为 Name=Value 或 Name>=Value：{raw}"
    ))
}

/// 合并多个 `--property` 筛选；同一属性多个值 OR，重复值去重。
pub fn merge_property_cli_filters(pairs: &[String]) -> Result<Value, String> {
    let mut merged = Map::new();
    for pair in pairs {
        let one = parse_property_cli_filter(pair)?;
        let object = one.as_object().cloned().unwrap_or_default();
        for (name, values) in object {
            let entry = merged
                .entry(name)
                .or_insert_with(|| Value::Array(Vec::new()));
            let Some(existing) = entry.as_array_mut() else {
                continue;
            };
            if let Some(values) = values.as_array() {
                for value in values {
                    if !existing.contains(value) {
                        existing.push(value.clone());
                    }
                }
            }
        }
    }
    Ok(Value::Object(merged))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 属性cli筛选解析支持比较符() {
        assert_eq!(
            parse_property_cli_filter("Severity=Critical").unwrap(),
            json!({"Severity": ["Critical"]})
        );
        assert_eq!(
            parse_property_cli_filter("Score>=3").unwrap(),
            json!({"Score": [{"op": "gte", "value": "3"}]})
        );
        assert!(parse_property_cli_filter("Severity").is_err());
        let merged = merge_property_cli_filters(&[
            "Severity=Critical".into(),
            "Severity=Major".into(),
            "Score<5".into(),
        ])
        .unwrap();
        assert_eq!(
            merged,
            json!({
                "Severity": ["Critical", "Major"],
                "Score": [{"op": "lt", "value": "5"}]
            })
        );
    }
}
