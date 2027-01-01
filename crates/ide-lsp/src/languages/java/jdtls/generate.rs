//! Generate (constructor, getters and setters, equals() and hashCode(), toString()) and Override / Implement
//! Methods through jdtls' own requests, the ones its prompt commands use in other clients: a `check` request lists
//! the members the code can be generated for, the UI picks them in a member chooser, and a `generate` request
//! computes the edit, which the UI applies itself. The members travel back to jdtls as it sent them.
use super::COMMAND_TIMEOUT;
use crate::{LspManager, protocol::convert};
use ide_core::{CancellationToken, DocId, IdeError, IdeResult, Pos, WorkspaceEdit};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// What Generate makes, and Override / Implement Methods.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JavaGenerate {
    Constructor,
    Getter,
    Setter,
    GetterAndSetter,
    EqualsHashCode,
    ToString,
    Override,
    Implement,
}

impl JavaGenerate {
    pub const ALL: [JavaGenerate; 8] = [
        JavaGenerate::Constructor,
        JavaGenerate::Getter,
        JavaGenerate::Setter,
        JavaGenerate::GetterAndSetter,
        JavaGenerate::EqualsHashCode,
        JavaGenerate::ToString,
        JavaGenerate::Override,
        JavaGenerate::Implement,
    ];

    /// The entry of the Generate list.
    pub fn label(self) -> &'static str {
        match self {
            JavaGenerate::Constructor => "Constructor",
            JavaGenerate::Getter => "Getter",
            JavaGenerate::Setter => "Setter",
            JavaGenerate::GetterAndSetter => "Getter and Setter",
            JavaGenerate::EqualsHashCode => "equals() and hashCode()",
            JavaGenerate::ToString => "toString()",
            JavaGenerate::Override => "Override Methods\u{2026}",
            JavaGenerate::Implement => "Implement Methods\u{2026}",
        }
    }

    /// The title of the member chooser.
    pub fn title(self) -> &'static str {
        match self {
            JavaGenerate::Constructor => "Choose Fields to Initialize by Constructor",
            JavaGenerate::Getter => "Select Fields to Generate Getters",
            JavaGenerate::Setter => "Select Fields to Generate Setters",
            JavaGenerate::GetterAndSetter => "Select Fields to Generate Getters and Setters",
            JavaGenerate::EqualsHashCode => "Choose Fields to Include in equals() and hashCode()",
            JavaGenerate::ToString => "Choose Fields to Include in toString()",
            JavaGenerate::Override => "Select Methods to Override",
            JavaGenerate::Implement => "Select Methods to Implement",
        }
    }

    /// What is said when there is nothing to choose from.
    pub fn nothing(self) -> &'static str {
        match self {
            JavaGenerate::Getter => "No fields without getter were found",
            JavaGenerate::Setter => "No fields without setter were found",
            JavaGenerate::GetterAndSetter => "No fields without getter and setter were found",
            JavaGenerate::Override => "No methods to override have been found",
            JavaGenerate::Implement => "No methods to implement have been found",
            _ => "No fields to include were found",
        }
    }

    /// Constructors can be made without fields: the chooser may confirm an empty choice.
    pub fn allows_none(self) -> bool {
        self == JavaGenerate::Constructor
    }

    fn check(self) -> &'static str {
        match self {
            JavaGenerate::Constructor => "java/checkConstructorsStatus",
            JavaGenerate::Getter | JavaGenerate::Setter | JavaGenerate::GetterAndSetter => {
                "java/resolveUnimplementedAccessors"
            }
            JavaGenerate::EqualsHashCode => "java/checkHashCodeEqualsStatus",
            JavaGenerate::ToString => "java/checkToStringStatus",
            JavaGenerate::Override | JavaGenerate::Implement => "java/listOverridableMethods",
        }
    }

    fn generate(self) -> &'static str {
        match self {
            JavaGenerate::Constructor => "java/generateConstructors",
            JavaGenerate::Getter | JavaGenerate::Setter | JavaGenerate::GetterAndSetter => "java/generateAccessors",
            JavaGenerate::EqualsHashCode => "java/generateHashCodeEquals",
            JavaGenerate::ToString => "java/generateToString",
            JavaGenerate::Override | JavaGenerate::Implement => "java/addOverridableMethods",
        }
    }

    /// jdtls' `AccessorKind`, by ordinal.
    fn accessor_kind(self) -> Option<u8> {
        match self {
            JavaGenerate::Getter => Some(0),
            JavaGenerate::Setter => Some(1),
            JavaGenerate::GetterAndSetter => Some(2),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MemberKind {
    Field,
    Method,
    Constructor,
}

/// One row of the member chooser.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateMember {
    pub label: String,
    /// Muted text after the label: the type of a field.
    pub detail: String,
    /// The heading of the member's group: the class declaring a method, or "Super Constructor".
    pub group: Option<String>,
    pub kind: MemberKind,
    pub checked: bool,
    raw: Value,
}

/// What can be generated for the class at the caret.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateInfo {
    pub what: JavaGenerate,
    pub class_name: String,
    pub members: Vec<GenerateMember>,
    /// Methods the generated ones replace (`equals`, `hashCode`, `toString`).
    pub replaces: Vec<String>,
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn list<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v.get(key).and_then(Value::as_array).into_iter().flatten()
}

fn signature(v: &Value) -> String {
    let params: Vec<&str> = list(v, "parameters").filter_map(Value::as_str).collect();
    format!("{}({})", text(v, "name"), params.join(", "))
}

fn field(v: &Value, checked: bool) -> GenerateMember {
    GenerateMember {
        label: text(v, "name"),
        detail: text(v, "type"),
        group: None,
        kind: MemberKind::Field,
        checked,
        raw: v.clone(),
    }
}

/// The chooser's rows from a `check` answer.
fn info_of(what: JavaGenerate, answer: Value) -> GenerateInfo {
    let mut members = Vec::new();
    let mut replaces = Vec::new();
    let class_name = text(&answer, "type");
    match what {
        JavaGenerate::Constructor => {
            let supers: Vec<&Value> = list(&answer, "constructors").collect();
            // One super constructor is used as it is; several are chosen from, the first one ticked.
            if supers.len() > 1 {
                members.extend(supers.iter().enumerate().map(|(i, c)| GenerateMember {
                    label: signature(c),
                    detail: String::new(),
                    group: Some("Super Constructor".to_owned()),
                    kind: MemberKind::Constructor,
                    checked: i == 0,
                    raw: (*c).clone(),
                }));
            } else {
                members.extend(supers.iter().map(|c| GenerateMember {
                    label: signature(c),
                    detail: String::new(),
                    group: None,
                    kind: MemberKind::Constructor,
                    checked: true,
                    raw: (*c).clone(),
                }));
            }
            members.extend(list(&answer, "fields").map(|f| field(f, flag(f, "isSelected"))));
        }
        JavaGenerate::Getter | JavaGenerate::Setter | JavaGenerate::GetterAndSetter => {
            let (getter, setter) = (what != JavaGenerate::Setter, what != JavaGenerate::Getter);
            for a in answer.as_array().into_iter().flatten() {
                let (get, set) = (getter && flag(a, "generateGetter"), setter && flag(a, "generateSetter"));
                if !get && !set {
                    continue;
                }
                let mut raw = a.clone();
                raw["generateGetter"] = json!(get);
                raw["generateSetter"] = json!(set);
                members.push(GenerateMember {
                    label: text(a, "fieldName"),
                    detail: text(a, "typeName"),
                    group: None,
                    kind: MemberKind::Field,
                    checked: true,
                    raw,
                });
            }
        }
        JavaGenerate::EqualsHashCode | JavaGenerate::ToString => {
            members.extend(list(&answer, "fields").map(|f| field(f, true)));
            if what == JavaGenerate::ToString {
                if flag(&answer, "exists") {
                    replaces.push("toString()".to_owned());
                }
            } else {
                replaces.extend(list(&answer, "existingMethods").filter_map(Value::as_str).map(|m| format!("{m}()")));
            }
        }
        JavaGenerate::Override | JavaGenerate::Implement => {
            for m in list(&answer, "methods") {
                let missing = flag(m, "unimplemented");
                if what == JavaGenerate::Implement && !missing {
                    continue;
                }
                members.push(GenerateMember {
                    label: signature(m),
                    detail: String::new(),
                    group: Some(text(m, "declaringClass")).filter(|g| !g.is_empty()),
                    kind: MemberKind::Method,
                    checked: missing && what == JavaGenerate::Implement,
                    raw: m.clone(),
                });
            }
        }
    }
    GenerateInfo { what, class_name, members, replaces }
}

/// The `generate` request's own part of the parameters, for the members at `chosen`.
fn generate_params(info: &GenerateInfo, chosen: &[usize]) -> Value {
    let picked = |kind: MemberKind| -> Vec<Value> {
        chosen.iter().filter_map(|i| info.members.get(*i)).filter(|m| m.kind == kind).map(|m| m.raw.clone()).collect()
    };
    match info.what {
        JavaGenerate::Constructor => {
            let mut constructors = picked(MemberKind::Constructor);
            if constructors.is_empty() {
                constructors
                    .extend(info.members.iter().find(|m| m.kind == MemberKind::Constructor).map(|m| m.raw.clone()));
            }
            json!({ "constructors": constructors, "fields": picked(MemberKind::Field) })
        }
        JavaGenerate::Getter | JavaGenerate::Setter | JavaGenerate::GetterAndSetter => {
            json!({ "accessors": picked(MemberKind::Field) })
        }
        JavaGenerate::EqualsHashCode => {
            json!({ "fields": picked(MemberKind::Field), "regenerate": !info.replaces.is_empty() })
        }
        JavaGenerate::ToString => json!({ "fields": picked(MemberKind::Field) }),
        JavaGenerate::Override | JavaGenerate::Implement => {
            json!({ "overridableMethods": picked(MemberKind::Method) })
        }
    }
}

impl LspManager {
    /// The members `what` can be generated for in the class at `pos`.
    pub async fn java_generate_info(
        &self,
        doc: DocId,
        pos: Pos,
        what: JavaGenerate,
        cancel: CancellationToken,
    ) -> IdeResult<GenerateInfo> {
        let (snap, t) = self.jdtls_target(doc, what.label()).await?;
        let mut params = Self::signature_context(&snap, &t, pos);
        if let Some(kind) = what.accessor_kind() {
            params["kind"] = json!(kind);
        }
        let answer: Value = self.call(&t, what.check(), params, Some(&cancel), COMMAND_TIMEOUT).await?;
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        if answer.is_null() {
            return Err(IdeError::invalid("The caret should be inside a class"));
        }
        Ok(info_of(what, answer))
    }

    /// The edit that generates `info.what` for the members at `chosen`; `None` when jdtls has nothing to change.
    pub async fn java_generate(
        &self,
        doc: DocId,
        pos: Pos,
        info: GenerateInfo,
        chosen: Vec<usize>,
        cancel: CancellationToken,
    ) -> IdeResult<Option<WorkspaceEdit>> {
        let (snap, t) = self.jdtls_target(doc, info.what.label()).await?;
        let mut params = generate_params(&info, &chosen);
        params["context"] = Self::signature_context(&snap, &t, pos);
        let answer: Option<lsp_types::WorkspaceEdit> =
            self.call(&t, info.what.generate(), params, Some(&cancel), COMMAND_TIMEOUT).await?;
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let conv = self.conv(t.enc());
        Ok(answer.map(|e| convert::workspace_edit(&conv, e)).filter(|e| !e.files.is_empty()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_of_the_answers() {
        let fields = json!({
            "type": "Point",
            "fields": [
                { "bindingKey": "LPoint;.x)I", "name": "x", "type": "int", "isField": true, "isSelected": false },
                { "bindingKey": "LPoint;.y)I", "name": "y", "type": "int", "isField": true, "isSelected": true },
            ],
            "existingMethods": ["equals"],
        });
        let info = info_of(JavaGenerate::EqualsHashCode, fields.clone());
        assert_eq!(info.class_name, "Point");
        assert_eq!(
            info.members.iter().map(|m| (m.label.as_str(), m.checked)).collect::<Vec<_>>(),
            [("x", true), ("y", true)]
        );
        assert_eq!(info.replaces, ["equals()"]);
        let params = generate_params(&info, &[1]);
        assert_eq!(params["fields"][0]["name"], "y");
        assert_eq!(params["regenerate"], true);

        let mut ctor = fields;
        ctor["constructors"] = json!([
            { "bindingKey": "a", "name": "Object", "parameters": [] },
        ]);
        let info = info_of(JavaGenerate::Constructor, ctor);
        assert_eq!(info.members[0].kind, MemberKind::Constructor);
        assert_eq!(info.members.iter().filter(|m| m.checked).count(), 2);
        let params = generate_params(&info, &[2]);
        assert_eq!(params["constructors"][0]["name"], "Object");
        assert_eq!(params["fields"].as_array().unwrap().len(), 1);

        let accessors = json!([
            { "fieldName": "x", "isStatic": false, "generateGetter": true, "generateSetter": false, "typeName": "int" },
            { "fieldName": "y", "isStatic": false, "generateGetter": true, "generateSetter": true, "typeName": "int" },
        ]);
        let setters = info_of(JavaGenerate::Setter, accessors.clone());
        assert_eq!(setters.members.len(), 1);
        assert_eq!(setters.members[0].raw["generateGetter"], false);
        assert_eq!(info_of(JavaGenerate::Getter, accessors).members.len(), 2);

        let methods = json!({
            "type": "Shop",
            "methods": [
                { "bindingKey": "k1", "name": "price", "parameters": ["int"], "unimplemented": true, "declaringClass": "Priced" },
                { "bindingKey": "k2", "name": "toString", "parameters": [], "unimplemented": false, "declaringClass": "Object" },
            ],
        });
        let all = info_of(JavaGenerate::Override, methods.clone());
        assert_eq!(all.members.iter().map(|m| m.label.as_str()).collect::<Vec<_>>(), ["price(int)", "toString()"]);
        assert_eq!(all.members[0].group.as_deref(), Some("Priced"));
        assert_eq!(info_of(JavaGenerate::Implement, methods).members.len(), 1);
    }
}
