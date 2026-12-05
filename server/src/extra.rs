//! Resolvers for string literals that name something defined elsewhere in the
//! project: environment variables, Symfony services, Doctrine fields, Yii
//! ActiveRecord columns and relations, RBAC items and Yii3 params.
//!
//! Each resolver answers three questions at once for the literal under the
//! cursor: what could be written here (completion), where the current value
//! is defined (go to definition), and what it is (hover).

use crate::classes::{configurable_properties, resolve_class_name};
use crate::framework::detect::PhpFramework;
use crate::framework::extra_index::{Entry, class_file, index_symfony_roles};
use crate::framework::yii_common::{ActiveRecordModelInfo, parse_php_tree};
use crate::framework::yii3::TextRange;
use crate::index::ProjectIndex;
use crate::textutil::{EnclosingCall, Quoted, enclosing_call, line_at, quoted_at, token_at};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub file: PathBuf,
    pub line: u32,
    pub character: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub label: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    /// What kind of name this is, e.g. "environment variable".
    pub what: &'static str,
    /// The current value under the cursor.
    pub value: String,
    /// Range a completion replaces.
    pub range: TextRange,
    /// The part of the value left of the cursor.
    pub prefix: String,
    pub candidates: Vec<Candidate>,
    /// Where `value` is defined. Empty when it is not defined anywhere.
    pub targets: Vec<Target>,
    pub hover: Option<String>,
}

impl Resolution {
    /// True when the project defines names of this kind but not this one.
    pub fn is_unknown(&self) -> bool {
        !self.candidates.is_empty() && self.targets.is_empty() && !self.value.is_empty()
    }
}

fn from_entries(
    what: &'static str,
    value: &str,
    prefix: &str,
    range: TextRange,
    entries: &[Entry],
) -> Resolution {
    let mut candidates: Vec<Candidate> = Vec::new();
    for entry in entries {
        match candidates.iter_mut().find(|c| c.label == entry.name) {
            Some(existing) => {
                if !entry.detail.is_empty() && !existing.detail.contains(&entry.detail) {
                    existing.detail = format!("{}, {}", existing.detail, entry.detail);
                }
            }
            None => candidates.push(Candidate {
                label: entry.name.clone(),
                detail: entry.detail.clone(),
            }),
        }
    }
    let matching: Vec<&Entry> = entries.iter().filter(|e| e.name == value).collect();
    let hover = matching.first().map(|_| {
        let details: Vec<&str> = matching
            .iter()
            .map(|e| e.detail.as_str())
            .filter(|d| !d.is_empty())
            .collect();
        if details.is_empty() {
            format!("**{what}** `{value}`")
        } else {
            format!("**{what}** `{value}`\n\n{}", details.join(", "))
        }
    });
    Resolution {
        what,
        value: value.to_string(),
        range,
        prefix: prefix.to_string(),
        candidates,
        targets: matching
            .iter()
            .map(|e| Target {
                file: e.file.clone(),
                line: e.line,
                character: e.character,
            })
            .collect(),
        hover,
    }
}

/// Text on the cursor's line to the left of the literal's opening quote.
fn before_quote<'a>(text: &'a str, q: &Quoted) -> &'a str {
    let line = line_at(text, q.range.start_line);
    line.get(..(q.range.start_character as usize).saturating_sub(1))
        .unwrap_or("")
        .trim_end()
}

/// True when the literal sits where an array key or a plain argument goes,
/// not on the value side of `=>`.
fn in_key_position(text: &str, q: &Quoted) -> bool {
    let before = before_quote(text, q);
    before.ends_with('[') || before.ends_with(',') || before.ends_with('(') || before.is_empty()
}

pub fn resolve_at(
    index: &mut ProjectIndex,
    path: &Path,
    text: &str,
    line: u32,
    character: u32,
) -> Option<Resolution> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let is_php = ext == "php";
    let is_yaml = matches!(ext, "yaml" | "yml");
    if ext == "twig" && index.framework == Some(PhpFramework::Symfony) {
        let q = quoted_at(text, line, character)?;
        let call = enclosing_call(text, q.open_offset);
        return resolve_symfony_role(index, text, &q, call.as_ref());
    }
    if !is_php && !is_yaml {
        return None;
    }

    if let Some(found) = resolve_env(index, text, line, character, is_php) {
        return Some(found);
    }
    if index.framework == Some(PhpFramework::Symfony)
        && let Some(found) = resolve_symfony_service(index, text, line, character, is_yaml)
    {
        return Some(found);
    }
    if !is_php {
        return None;
    }
    let q = quoted_at(text, line, character)?;
    let call = enclosing_call(text, q.open_offset);

    if let Some(found) = resolve_doctrine(index, path, text, &q, call.as_ref(), character) {
        return Some(found);
    }
    if index.framework == Some(PhpFramework::Symfony) {
        if let Some(found) = resolve_symfony_role(index, text, &q, call.as_ref()) {
            return Some(found);
        }
        if let Some(found) = resolve_symfony_form_field(index, text, &q, call.as_ref()) {
            return Some(found);
        }
    }
    match index.framework {
        Some(PhpFramework::Yii2) => resolve_yii2(index, path, text, &q, call.as_ref()),
        // Yii3's ActiveRecord has the same query methods as Yii2's.
        Some(PhpFramework::Yii3) => resolve_yii3(index, text, &q)
            .or_else(|| resolve_yii2(index, path, text, &q, call.as_ref())),
        _ => None,
    }
}

// ── Environment variables ────────────────────────────────────────────────────

fn resolve_env(
    index: &mut ProjectIndex,
    text: &str,
    line: u32,
    character: u32,
    is_php: bool,
) -> Option<Resolution> {
    let line_str = line_at(text, line);
    let col = (character as usize).min(line_str.len());

    // `%env(NAME)%` and `%env(resolve:NAME)%`, in YAML or in a PHP attribute.
    let mut search_from = 0;
    while let Some(found) = line_str[search_from..].find("%env(") {
        let open = search_from + found + 5;
        let close = line_str[open..]
            .find(')')
            .map_or(line_str.len(), |c| open + c);
        if open <= col && col <= close {
            let inner = &line_str[open..close];
            let name_start = open + inner.rfind(':').map_or(0, |c| c + 1);
            if col < name_start {
                return None;
            }
            let entries = index.env_keys();
            return Some(from_entries(
                "environment variable",
                &line_str[name_start..close],
                &line_str[name_start..col],
                TextRange {
                    start_line: line,
                    start_character: name_start as u32,
                    end_line: line,
                    end_character: close as u32,
                },
                &entries,
            ));
        }
        search_from = close;
    }

    if !is_php {
        return None;
    }
    let q = quoted_at(text, line, character)?;
    let before = before_quote(text, &q);
    // Laravel's `env()` belongs to the Laravel extensions.
    let reads_env = before.ends_with("$_ENV[")
        || before.ends_with("$_SERVER[")
        || before.ends_with("getenv(")
        || (index.framework != Some(PhpFramework::Laravel) && before.ends_with("env("));
    if !reads_env {
        return None;
    }
    let entries = index.env_keys();
    let mut found = from_entries(
        "environment variable",
        &q.value,
        &q.prefix,
        q.range.clone(),
        &entries,
    );
    // `$_SERVER` and `getenv()` also hold names that no dotenv file defines.
    if before.ends_with("$_SERVER[") || before.ends_with("getenv(") {
        found.what = "environment variable (may come from the server)";
    }
    Some(found)
}

// ── Symfony services ─────────────────────────────────────────────────────────

fn resolve_symfony_service(
    index: &mut ProjectIndex,
    text: &str,
    line: u32,
    character: u32,
    is_yaml: bool,
) -> Option<Resolution> {
    if is_yaml {
        let (token, prefix, range) = token_at(text, line, character, |c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '\\' | '.' | '@')
        })?;
        if let Some(id) = token.strip_prefix('@') {
            let id_range = TextRange {
                start_character: range.start_character + 1,
                ..range
            };
            let services = index.symfony_services();
            let mut found = from_entries(
                "service",
                id,
                prefix.strip_prefix('@').unwrap_or(""),
                id_range,
                &services,
            );
            // An id that is a class name need not be listed: autowiring
            // registers every class under the `resource` directories.
            if found.targets.is_empty()
                && let Some(file) = class_file(&index.root, id)
            {
                found.targets.push(Target {
                    file,
                    line: 0,
                    character: 0,
                });
                found.hover = Some(format!("**service** `{id}` (autowired class)"));
            }
            return Some(found);
        }
        // A bare class name: a service id key, or a `class:` value.
        if token.contains('\\')
            && let Some(file) = class_file(&index.root, token.trim_end_matches('\\'))
        {
            return Some(Resolution {
                what: "class",
                value: token.clone(),
                range,
                prefix,
                candidates: Vec::new(),
                targets: vec![Target {
                    file,
                    line: 0,
                    character: 0,
                }],
                hover: Some(format!("**class** `{token}`")),
            });
        }
        return None;
    }

    // PHP: #[Autowire(service: 'id')] and #[Autowire(param: 'name')].
    let q = quoted_at(text, line, character)?;
    let before = before_quote(text, &q);
    if !before.contains("Autowire") && !before.contains("AutowireLocator") {
        return None;
    }
    if before.ends_with("service:") {
        let services = index.symfony_services();
        let mut found = from_entries("service", &q.value, &q.prefix, q.range.clone(), &services);
        if found.targets.is_empty()
            && let Some(file) = class_file(&index.root, &q.value)
        {
            found.targets.push(Target {
                file,
                line: 0,
                character: 0,
            });
        }
        return Some(found);
    }
    if before.ends_with("param:") {
        let entries: Vec<Entry> = index
            .symfony_parameters()
            .into_values()
            .map(|p| Entry {
                name: p.name,
                detail: p.value,
                file: p.file_path,
                line: p.range.start_line,
                character: p.range.start_character,
            })
            .collect();
        return Some(from_entries(
            "parameter",
            &q.value,
            &q.prefix,
            q.range.clone(),
            &entries,
        ));
    }
    None
}

// ── Model fields (Doctrine, Yii ActiveRecord) ────────────────────────────────

fn model_field_entries(
    model: &ActiveRecordModelInfo,
    columns: bool,
    relations: bool,
) -> Vec<Entry> {
    let mut entries = Vec::new();
    if columns {
        for col in &model.columns {
            entries.push(Entry {
                name: col.name.clone(),
                detail: format!("{} · {}", col.col_type, model.class_name),
                file: col.source_file.clone(),
                line: col.line,
                character: 0,
            });
        }
    }
    if relations {
        for rel in &model.relations {
            entries.push(Entry {
                name: rel.name.clone(),
                detail: format!("{} {} · {}", rel.kind, rel.target_class, model.class_name),
                file: model.file_path.clone(),
                line: rel.line,
                character: 0,
            });
        }
    }
    entries
}

fn model_named(index: &mut ProjectIndex, class: &str) -> Option<ActiveRecordModelInfo> {
    let short = class.rsplit('\\').next().unwrap_or(class);
    index
        .all_models()
        .into_iter()
        .find(|m| m.class_name == short)
}

fn model_of_file(index: &mut ProjectIndex, path: &Path) -> Option<ActiveRecordModelInfo> {
    index.all_models().into_iter().find(|m| m.file_path == path)
}

/// The identifier just before `::class`, e.g. `Post` in `getRepository(Post::class)`.
fn class_constant_in(text: &str) -> Option<String> {
    let pos = text.find("::class")?;
    let name: String = text[..pos]
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '\\'))
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    (!name.is_empty()).then_some(name)
}

/// The Doctrine entity a repository call is made on.
fn doctrine_entity_for(
    index: &mut ProjectIndex,
    path: &Path,
    text: &str,
    receiver: &str,
) -> Option<ActiveRecordModelInfo> {
    let pairs = index.doctrine_entity_repositories();
    // `$em->getRepository(Post::class)->findBy(...)`
    if let Some(tail) = receiver.rsplit("getRepository(").next()
        && receiver.contains("getRepository(")
        && let Some(class) = class_constant_in(tail)
    {
        return model_named(index, &class);
    }
    // Inside the repository class itself.
    if matches!(receiver, "$this" | "parent" | "self" | "static" | "")
        && let Some(pair) = pairs.iter().find(|p| p.repository_file == path)
    {
        return model_named(index, &pair.entity_class.clone());
    }
    // `$this->postRepository->findBy(...)` / `$posts->findBy(...)`: the
    // variable's declared type, or its name.
    let ident: String = receiver
        .rsplit(['>', '$'])
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if ident.is_empty() {
        return None;
    }
    let declared = text.lines().find_map(|l| {
        let pos = l.find(&format!("${ident}"))?;
        let ty = l[..pos]
            .trim_end()
            .rsplit([' ', '(', ',', '?', '\\'])
            .next()?;
        ty.ends_with("Repository").then(|| ty.to_string())
    });
    let lower = ident.to_ascii_lowercase();
    let pair = pairs.iter().find(|p| {
        let repo_short = p.repository_class.rsplit('\\').next().unwrap_or("");
        let entity_short = p
            .entity_class
            .rsplit('\\')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        declared.as_deref() == Some(repo_short)
            || repo_short.to_ascii_lowercase() == lower
            || lower == format!("{entity_short}s")
            || lower == format!("{entity_short}repo")
    });
    if let Some(pair) = pair {
        return model_named(index, &pair.entity_class.clone());
    }
    // An entity without `repositoryClass` is not paired; `TagRepository`
    // still names its entity by convention.
    let by_convention = declared
        .as_deref()
        .and_then(|ty| ty.strip_suffix("Repository"))
        .map(str::to_ascii_lowercase)
        .or_else(|| lower.strip_suffix("repository").map(str::to_string))
        .or_else(|| lower.strip_suffix("repo").map(str::to_string))
        .filter(|name| !name.is_empty())?;
    index
        .all_models()
        .into_iter()
        .find(|m| m.class_name.to_ascii_lowercase() == by_convention)
}

fn resolve_doctrine(
    index: &mut ProjectIndex,
    path: &Path,
    text: &str,
    q: &Quoted,
    call: Option<&EnclosingCall>,
    character: u32,
) -> Option<Resolution> {
    let before = before_quote(text, q);

    // #[ORM\OneToMany(targetEntity: Comment::class, mappedBy: 'post')]
    if before.ends_with("mappedBy:") || before.ends_with("inversedBy:") {
        let attribute_start = text[..q.open_offset].rfind("#[")?;
        let attribute = &text[attribute_start..q.open_offset];
        let target = attribute
            .split("targetEntity:")
            .nth(1)
            .and_then(class_constant_in)?;
        let model = model_named(index, &target)?;
        let entries = model_field_entries(&model, true, true);
        return Some(from_entries(
            "entity field",
            &q.value,
            &q.prefix,
            q.range.clone(),
            &entries,
        ));
    }

    // `findBy(['title' => …])`, `findOneBy([...])`, `count([...])`: array keys.
    if let Some(call) = call
        && matches!(
            call.name.as_str(),
            "findBy" | "findOneBy" | "count" | "matching"
        )
        && call.args_before.trim_start().starts_with('[')
        && in_key_position(text, q)
        && let Some(model) = doctrine_entity_for(index, path, text, &call.receiver)
    {
        let entries = model_field_entries(&model, true, true);
        return Some(from_entries(
            "entity field",
            &q.value,
            &q.prefix,
            q.range.clone(),
            &entries,
        ));
    }

    // QueryBuilder strings: `'p.title = :title'` after `createQueryBuilder('p')`.
    let alias = text.split("createQueryBuilder(").nth(1).and_then(|rest| {
        let rest = rest.trim_start();
        let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
        Some(rest[1..].split(quote).next()?.to_string())
    })?;
    let (token, prefix, range) = token_at(text, q.range.start_line, character, |c| {
        c.is_ascii_alphanumeric() || matches!(c, '_' | '.')
    })?;
    let field = token.strip_prefix(&format!("{alias}."))?;
    let field_prefix = prefix.strip_prefix(&format!("{alias}."))?;
    let pairs = index.doctrine_entity_repositories();
    let entity = pairs
        .iter()
        .find(|p| p.repository_file == path)?
        .entity_class
        .clone();
    let model = model_named(index, &entity)?;
    let entries = model_field_entries(&model, true, true);
    Some(from_entries(
        "entity field",
        field,
        field_prefix,
        TextRange {
            start_character: range.start_character + alias.len() as u32 + 1,
            ..range
        },
        &entries,
    ))
}

// ── Yii2 ─────────────────────────────────────────────────────────────────────

const YII_COLUMN_CALLS: [&str; 16] = [
    "where",
    "andWhere",
    "orWhere",
    "filterWhere",
    "andFilterWhere",
    "orFilterWhere",
    "orderBy",
    "addOrderBy",
    "select",
    "addSelect",
    "groupBy",
    "indexBy",
    "findOne",
    "findAll",
    "updateAll",
    "deleteAll",
];
const YII_RELATION_CALLS: [&str; 4] = ["with", "joinWith", "innerJoinWith", "leftJoinWith"];

/// The ActiveRecord class a query chain starts from: `Post::find()->…`,
/// `Post::findOne(…)`, or `$this` / `static` inside the model.
fn yii_model_for(
    index: &mut ProjectIndex,
    path: &Path,
    call: &EnclosingCall,
) -> Option<ActiveRecordModelInfo> {
    let receiver = call.receiver.trim();
    let head: String = receiver
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '\\' | '$'))
        .collect();
    if matches!(head.as_str(), "$this" | "static" | "self" | "") {
        return model_of_file(index, path);
    }
    if head.starts_with('$') {
        return None;
    }
    let is_static_start =
        receiver.len() == head.len() || receiver[head.len()..].trim_start().starts_with("::");
    if !is_static_start {
        return None;
    }
    index
        .active_record_models()
        .into_values()
        .find(|m| m.class_name == head.rsplit('\\').next().unwrap_or(&head))
}

fn resolve_yii2(
    index: &mut ProjectIndex,
    path: &Path,
    text: &str,
    q: &Quoted,
    call: Option<&EnclosingCall>,
) -> Option<Resolution> {
    let before = before_quote(text, q);

    if let Some(found) = resolve_yii2_config(index, path, text, q) {
        return Some(found);
    }

    // RBAC: `Yii::$app->user->can('updatePost')`, `'roles' => ['admin']`.
    let is_rbac_call = call.is_some_and(|c| {
        matches!(
            c.name.as_str(),
            "can" | "checkAccess" | "getPermission" | "getRole"
        )
    });
    let on_line = line_at(text, q.range.start_line);
    let is_rbac_list = on_line.contains("'roles'") || on_line.contains("'permissions'");
    if is_rbac_call || (is_rbac_list && before.contains("=>")) {
        let items = index.yii2_rbac_items();
        if !items.is_empty() && !matches!(q.value.as_str(), "@" | "?") {
            return Some(from_entries(
                "RBAC item",
                &q.value,
                &q.prefix,
                q.range.clone(),
                &items,
            ));
        }
    }

    if let Some(call) = call {
        if YII_RELATION_CALLS.contains(&call.name.as_str()) {
            let model = yii_model_for(index, path, call)?;
            let entries = model_field_entries(&model, false, true);
            // `with('author.profile')`: only the first segment is this model's.
            let first = q.value.split('.').next().unwrap_or("");
            if q.prefix.contains('.') {
                return None;
            }
            return Some(from_entries(
                "relation",
                first,
                &q.prefix,
                q.range.clone(),
                &entries,
            ));
        }
        if YII_COLUMN_CALLS.contains(&call.name.as_str()) && in_key_position(text, q) {
            let model = yii_model_for(index, path, call)?;
            let entries = model_field_entries(&model, true, false);
            return Some(from_entries(
                "column",
                &q.value,
                &q.prefix,
                q.range.clone(),
                &entries,
            ));
        }
    }

    // Attribute names inside the model's own `rules()`.
    let model = model_of_file(index, path)?;
    let upto = &text[..q.open_offset];
    let last_function = upto.rfind("function ")?;
    if !upto[last_function..].starts_with("function rules(") || !in_key_position(text, q) {
        return None;
    }
    // `[['title', 'body'], 'required']` and `['title', 'string']`: the element
    // after the attribute list, or after a single attribute, is the validator.
    let lead = before.trim_start();
    let after_attribute_list = lead.ends_with("],");
    let after_single_attribute =
        lead.ends_with(',') && lead.matches('[').count() == 1 && lead.contains(['\'', '"']);
    if after_attribute_list || after_single_attribute {
        return None;
    }
    let entries = model_field_entries(&model, true, false);
    Some(from_entries(
        "attribute",
        &q.value,
        &q.prefix,
        q.range.clone(),
        &entries,
    ))
}

// ── Symfony security roles and form fields ───────────────────────────────────

/// `is_granted('ROLE_ADMIN')`, `denyAccessUnlessGranted('ROLE_ADMIN')` and
/// `#[IsGranted('ROLE_ADMIN')]`, in PHP and Twig.
fn resolve_symfony_role(
    index: &mut ProjectIndex,
    text: &str,
    q: &Quoted,
    call: Option<&EnclosingCall>,
) -> Option<Resolution> {
    let call = call?;
    if !matches!(
        call.name.as_str(),
        "is_granted" | "isGranted" | "IsGranted" | "denyAccessUnlessGranted"
    ) || !in_key_position(text, q)
        || call.args_before.contains(',')
    {
        return None;
    }
    // Only the first argument is the attribute; a voter attribute such as
    // `'POST_EDIT'` is not a role and is left alone.
    if !q.value.is_empty() && !"ROLE_".starts_with(&q.value) && !q.value.starts_with("ROLE_") {
        return None;
    }
    let roles = index_symfony_roles(&index.root);
    if roles.is_empty() {
        return None;
    }
    Some(from_entries(
        "role",
        &q.value,
        &q.prefix,
        q.range.clone(),
        &roles,
    ))
}

/// `$builder->add('title')` in a form type: a field of its `data_class`.
fn resolve_symfony_form_field(
    index: &mut ProjectIndex,
    text: &str,
    q: &Quoted,
    call: Option<&EnclosingCall>,
) -> Option<Resolution> {
    let call = call?;
    if call.name != "add"
        || call.args_before.contains(',')
        || !in_key_position(text, q)
        || !text.contains("AbstractType")
    {
        return None;
    }
    let entity = text
        .split("'data_class'")
        .nth(1)
        .or_else(|| text.split("\"data_class\"").nth(1))
        .and_then(|rest| class_constant_in(rest.lines().next().unwrap_or("")))?;
    let model = model_named(index, &entity)?;
    let entries = model_field_entries(&model, true, true);
    Some(from_entries(
        "form field",
        &q.value,
        &q.prefix,
        q.range.clone(),
        &entries,
    ))
}

// ── Yii2 configuration arrays ────────────────────────────────────────────────

/// The class behind each core application component, for a component that is
/// configured without a `'class'` key.
const YII2_CORE_COMPONENTS: &[(&str, &str)] = &[
    ("db", "yii\\db\\Connection"),
    ("cache", "yii\\caching\\FileCache"),
    ("log", "yii\\log\\Dispatcher"),
    ("mailer", "yii\\swiftmailer\\Mailer"),
    ("i18n", "yii\\i18n\\I18N"),
    ("formatter", "yii\\i18n\\Formatter"),
    ("urlManager", "yii\\web\\UrlManager"),
    ("view", "yii\\web\\View"),
    ("assetManager", "yii\\web\\AssetManager"),
    ("security", "yii\\base\\Security"),
    ("request", "yii\\web\\Request"),
    ("response", "yii\\web\\Response"),
    ("session", "yii\\web\\Session"),
    ("user", "yii\\web\\User"),
    ("errorHandler", "yii\\web\\ErrorHandler"),
];

/// The same ids in a console application.
const YII2_CONSOLE_COMPONENTS: &[(&str, &str)] = &[
    ("request", "yii\\console\\Request"),
    ("response", "yii\\console\\Response"),
    ("errorHandler", "yii\\console\\ErrorHandler"),
];

fn string_value<'a>(node: tree_sitter::Node, text: &'a str) -> Option<&'a str> {
    matches!(node.kind(), "string" | "encapsed_string")
        .then(|| text[node.byte_range()].trim_matches(['\'', '"']))
}

/// The key of an array element, when it is a string and the element has one.
fn element_key<'a>(element: tree_sitter::Node, text: &'a str) -> Option<&'a str> {
    if element.named_child_count() < 2 {
        return None;
    }
    string_value(element.named_child(0)?, text)
}

/// The class a value names: `Foo::class`, `'app\\Foo'` or `"app\\\\Foo"`.
fn class_named_by(value: tree_sitter::Node, text: &str) -> Option<String> {
    match value.kind() {
        "class_constant_access_expression" => {
            let scope = value.named_child(0)?;
            let member = value.named_child(1)?;
            (&text[member.byte_range()] == "class")
                .then(|| resolve_class_name(text, &text[scope.byte_range()]))
        }
        "string" | "encapsed_string" => {
            let name = string_value(value, text)?.replace("\\\\", "\\");
            (!name.is_empty()).then(|| name.trim_start_matches('\\').to_string())
        }
        _ => None,
    }
}

/// The class an array configures: its `'class'` element, the widget or object
/// it is passed to, or the core component it is the configuration of.
fn configured_class(array: tree_sitter::Node, path: &Path, text: &str) -> Option<String> {
    let mut cursor = array.walk();
    for element in array.named_children(&mut cursor) {
        if element.kind() == "array_element_initializer"
            && matches!(element_key(element, text), Some("class" | "__class"))
            && let Some(value) = element.named_child(1)
        {
            return class_named_by(value, text);
        }
    }

    let holder = array.parent()?;
    // `Foo::widget([...])`, `Foo::begin([...])`, `new Foo([...])`.
    if holder.kind() == "argument" {
        let call = holder.parent()?.parent()?;
        let class = match call.kind() {
            "scoped_call_expression" => {
                let method = call.child_by_field_name("name")?;
                matches!(&text[method.byte_range()], "widget" | "begin")
                    .then(|| call.child_by_field_name("scope"))
                    .flatten()
            }
            "object_creation_expression" => call.named_child(0),
            _ => None,
        }?;
        return matches!(class.kind(), "name" | "qualified_name")
            .then(|| resolve_class_name(text, &text[class.byte_range()]));
    }
    // `'components' => ['db' => [...]]`.
    if holder.kind() == "array_element_initializer" {
        let id = element_key(holder, text)?;
        let components = holder.parent()?.parent()?;
        if components.kind() != "array_element_initializer"
            || element_key(components, text) != Some("components")
        {
            return None;
        }
        let console = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.contains("console"));
        let lookup = |table: &[(&str, &str)]| {
            table
                .iter()
                .find(|(known, _)| *known == id)
                .map(|(_, class)| class.to_string())
        };
        return console
            .then(|| lookup(YII2_CONSOLE_COMPONENTS))
            .flatten()
            .or_else(|| lookup(YII2_CORE_COMPONENTS));
    }
    None
}

/// A key of a configuration array: a property of the configured class.
fn resolve_yii2_config(
    index: &mut ProjectIndex,
    path: &Path,
    text: &str,
    q: &Quoted,
) -> Option<Resolution> {
    if index.framework != Some(PhpFramework::Yii2) {
        return None;
    }
    let tree = parse_php_tree(text)?;
    let mut node = tree
        .root_node()
        .descendant_for_byte_range(q.open_offset, q.open_offset + 1)?;
    while !matches!(node.kind(), "string" | "encapsed_string") {
        node = node.parent()?;
    }
    let element = node.parent()?;
    if element.kind() != "array_element_initializer" || element.named_child(0) != Some(node) {
        return None;
    }
    let array = element.parent()?;
    if array.kind() != "array_creation_expression" {
        return None;
    }
    // `on click` and `as tracker` attach an event handler and a behavior.
    if q.value.starts_with("on ") || q.value.starts_with("as ") || q.value == "class" {
        return None;
    }
    let class = configured_class(array, path, text)?;
    let properties = configurable_properties(&index.root, &class);
    if properties.is_empty() {
        return None;
    }
    Some(from_entries(
        "property",
        &q.value,
        &q.prefix,
        q.range.clone(),
        &properties,
    ))
}

// ── Yii3 ─────────────────────────────────────────────────────────────────────

fn resolve_yii3(index: &mut ProjectIndex, text: &str, q: &Quoted) -> Option<Resolution> {
    let before = before_quote(text, q);
    if before.ends_with("$params[") {
        let params = index.yii3_params();
        return Some(from_entries(
            "config param",
            &q.value,
            &q.prefix,
            q.range.clone(),
            &params,
        ));
    }
    None
}
