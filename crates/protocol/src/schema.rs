use std::collections::BTreeMap;
use std::io;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::invalid;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ValueType {
    String,
    Integer,
    Number,
    Boolean,
    Object,
    Array,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum AdditionalProperties {
    Allow,
    #[default]
    Reject,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Schema {
    #[serde(rename = "type")]
    kind: ValueType,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    nullable: bool,
    #[serde(default)]
    properties: BTreeMap<String, Schema>,
    #[serde(default)]
    items: Option<Box<Schema>>,
    #[serde(default)]
    minimum: Option<i64>,
    #[serde(default)]
    maximum: Option<i64>,
    #[serde(default)]
    min_length: Option<usize>,
    #[serde(default)]
    max_length: Option<usize>,
    #[serde(rename = "enum", default)]
    choices: Option<Vec<Value>>,
    #[serde(default)]
    additional_properties: AdditionalProperties,
    #[serde(default)]
    sensitive: bool,
}

impl Schema {
    pub fn properties(&self) -> &BTreeMap<String, Schema> {
        &self.properties
    }

    pub fn nullable(&self) -> bool {
        self.nullable
    }

    /// Return the persistable portion of a value. A sensitive field is omitted as a whole.
    pub fn public_value(&self, value: &Value) -> Option<Value> {
        if self.sensitive {
            return None;
        }
        match value {
            Value::Object(o) => Some(Value::Object(
                o.iter()
                    .filter_map(|(k, v)| {
                        let kept = match self.properties.get(k) {
                            Some(schema) => schema.public_value(v),
                            None => Some(v.clone()),
                        };
                        kept.map(|v| (k.clone(), v))
                    })
                    .collect(),
            )),
            Value::Array(a) if self.items.is_some() => Some(Value::Array(
                a.iter()
                    .filter_map(|v| self.items.as_ref()?.public_value(v))
                    .collect(),
            )),
            _ => Some(value.clone()),
        }
    }
    pub fn has_sensitive_fields(&self) -> bool {
        self.sensitive
            || self.properties.values().any(Self::has_sensitive_fields)
            || self
                .items
                .as_ref()
                .is_some_and(|s| s.has_sensitive_fields())
    }

    pub fn is_setting_type(&self) -> bool {
        matches!(
            self.kind,
            ValueType::String | ValueType::Integer | ValueType::Number | ValueType::Boolean
        )
    }
    pub fn type_name(&self) -> &'static str {
        match self.kind {
            ValueType::String => "string",
            ValueType::Integer => "integer",
            ValueType::Number => "number",
            ValueType::Boolean => "boolean",
            ValueType::Object => "object",
            ValueType::Array => "array",
        }
    }
    pub fn contains_sensitive_value(&self, value: &Value) -> bool {
        self.sensitive
            || value.as_object().is_some_and(|o| {
                o.iter().any(|(k, v)| {
                    self.properties
                        .get(k)
                        .is_some_and(|d| d.contains_sensitive_value(v))
                })
            })
            || self.items.as_deref().is_some_and(|d| {
                value
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| d.contains_sensitive_value(v)))
            })
    }
    pub fn validate(&self, value: &Value) -> io::Result<()> {
        self.validate_at(value, "$")
    }

    pub(crate) fn check_definition(&self, path: &str) -> io::Result<()> {
        let fail = |why| Err(invalid(format!("MANIFEST_INVALID {path}：{why}")));
        if self.kind != ValueType::Object
            && (!self.properties.is_empty()
                || self.additional_properties == AdditionalProperties::Allow)
        {
            return fail("只有 object 可以定义对象字段");
        }
        if (self.kind == ValueType::Array) != self.items.is_some() {
            return fail("只有 array 必须指定 items");
        }
        if !matches!(self.kind, ValueType::Number | ValueType::Integer)
            && (self.minimum.is_some() || self.maximum.is_some())
        {
            return fail("数值约束不适用于该类型");
        }
        if self.kind != ValueType::String
            && (self.min_length.is_some() || self.max_length.is_some())
        {
            return fail("文本长度不适用于该类型");
        }
        if self
            .minimum
            .zip(self.maximum)
            .is_some_and(|(low, high)| low > high)
            || self
                .min_length
                .zip(self.max_length)
                .is_some_and(|(low, high)| low > high)
        {
            return fail("下界超过上界");
        }
        for (key, field) in &self.properties {
            if key.is_empty() || key.len() > 128 {
                return fail("字段名为空或过长");
            }
            field.check_definition(&format!("{path}/properties/{key}"))?;
        }
        if let Some(item) = &self.items {
            item.check_definition(&format!("{path}/items"))?;
        }
        if let Some(choices) = &self.choices {
            if choices.is_empty() {
                return fail("enum 不能为空");
            }
            for value in choices {
                self.validate_at(value, &format!("{path}/enum"))?;
            }
        }
        Ok(())
    }

    pub(crate) fn is_object(&self) -> bool {
        self.kind == ValueType::Object
    }

    pub(crate) fn validate_defaults(&self, value: &Value) -> io::Result<()> {
        let object = value
            .as_object()
            .ok_or_else(|| invalid("默认参数必须是对象"))?;
        for (key, v) in object {
            match self.properties.get(key) {
                Some(field) => field.validate_at(v, &format!("$/{key}"))?,
                None if self.additional_properties == AdditionalProperties::Reject => {
                    return Err(invalid("默认参数包含未声明字段"));
                }
                None => {}
            }
        }
        Ok(())
    }

    fn validate_at(&self, value: &Value, path: &str) -> io::Result<()> {
        let fail = |why| Err(invalid(format!("{path}：{why}")));
        if self
            .choices
            .as_ref()
            .is_some_and(|choices| !choices.contains(value))
        {
            return fail("不在允许值范围内");
        }
        if value.is_null() && self.nullable {
            return Ok(());
        }
        match (self.kind, value) {
            (ValueType::String, Value::String(text)) => {
                let length = text.chars().count();
                if self.min_length.is_some_and(|min| length < min)
                    || self.max_length.is_some_and(|max| length > max)
                {
                    return fail("文本长度超出范围");
                }
            }
            (ValueType::Boolean, Value::Bool(_)) => {}
            (ValueType::Integer | ValueType::Number, Value::Number(number)) => {
                // 整数先转 i128 比较，以保留 i64 和 u64 的全部精度。
                let integer = number
                    .as_i64()
                    .map(i128::from)
                    .or_else(|| number.as_u64().map(i128::from));
                let out_of_range = if let Some(n) = integer {
                    self.minimum.is_some_and(|min| n < i128::from(min))
                        || self.maximum.is_some_and(|max| n > i128::from(max))
                } else if self.kind == ValueType::Integer {
                    return fail("需要整数");
                } else {
                    let n = number.as_f64().ok_or_else(|| invalid("非有限数"))?;
                    self.minimum.is_some_and(|min| n < min as f64)
                        || self.maximum.is_some_and(|max| n > max as f64)
                };
                if out_of_range {
                    return fail("数值超出范围");
                }
            }
            (ValueType::Object, Value::Object(object)) => {
                for (key, field) in &self.properties {
                    match object.get(key) {
                        Some(v) => field.validate_at(v, &format!("{path}/{key}"))?,
                        None if field.required => {
                            return Err(invalid(format!("{path}/{key}：缺少必填值")));
                        }
                        None => {}
                    }
                }
                if self.additional_properties == AdditionalProperties::Reject
                    && object.keys().any(|key| !self.properties.contains_key(key))
                {
                    return fail("包含未声明的字段");
                }
            }
            (ValueType::Array, Value::Array(array)) => {
                let item = self
                    .items
                    .as_ref()
                    .ok_or_else(|| invalid("缺少 items 契约"))?;
                for (index, value) in array.iter().enumerate() {
                    item.validate_at(value, &format!("{path}/{index}"))?;
                }
            }
            _ => return fail("数据类型不匹配"),
        }
        Ok(())
    }
}
