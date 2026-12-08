//! Rails by its conventions (web: `features/rails`): Navigate › Related Symbol between a controller (and the
//! action at the caret), its views, helper and model, a model's migrations; and Go to Declaration on the method
//! symbols of callbacks (`before_action :load_user`) and on the controller actions of `config/routes.rb`.

use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    View,
    Controller,
    Helper,
    Model,
    Migration,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::View => "View",
            Group::Controller => "Controller",
            Group::Helper => "Helper",
            Group::Model => "Model",
            Group::Migration => "Migration",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub path: PathBuf,
    pub group: Group,
    /// 0-based line of the action's `def`.
    pub line: Option<u32>,
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RailsFile {
    Controller { root: String, resource: String },
    Helper { root: String, resource: String },
    View { root: String, resource: String, file: String },
    Model { root: String, model: String },
}

const IRREGULAR: [(&str, &str); 4] = [("person", "people"), ("man", "men"), ("woman", "women"), ("child", "children")];

fn consonant_y(word: &str, suffix_len: usize) -> bool {
    word.len() > suffix_len && word[..word.len() - suffix_len].chars().last().is_some_and(|c| !"aeiou".contains(c))
}

pub fn pluralize(word: &str) -> String {
    if let Some((_, plural)) = IRREGULAR.iter().find(|(s, _)| *s == word) {
        return (*plural).to_owned();
    }
    if word.ends_with('y') && consonant_y(word, 1) {
        return format!("{}ies", &word[..word.len() - 1]);
    }
    if ["s", "x", "z", "ch", "sh"].iter().any(|s| word.ends_with(s)) {
        return format!("{word}es");
    }
    format!("{word}s")
}

pub fn singularize(word: &str) -> String {
    if let Some((single, _)) = IRREGULAR.iter().find(|(_, p)| *p == word) {
        return (*single).to_owned();
    }
    if word.ends_with("ies") && consonant_y(word, 3) {
        return format!("{}y", &word[..word.len() - 3]);
    }
    if ["sses", "xes", "zes", "ches", "shes"].iter().any(|s| word.ends_with(s)) {
        return word[..word.len() - 2].to_owned();
    }
    if word.ends_with('s') && !word.ends_with("ss") {
        return word[..word.len() - 1].to_owned();
    }
    word.to_owned()
}

fn camel(s: &str) -> String {
    s.split('_')
        .map(|part| {
            let mut c = part.chars();
            c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
        })
        .collect()
}

/// `admin/users` → `Admin::UsersController`.
pub fn controller_name(resource: &str) -> String {
    format!("{}Controller", resource.split('/').map(camel).collect::<Vec<_>>().join("::"))
}

fn rails_file(path: &str) -> Option<RailsFile> {
    static APP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(.*)/app/(controllers|views|helpers|models)/(.+)$").unwrap());
    let m = APP.captures(path)?;
    let (root, dir, rest) = (m[1].to_owned(), &m[2], &m[3]);
    match dir {
        "controllers" => {
            let resource = rest.strip_suffix("_controller.rb").filter(|r| *r != "application")?;
            Some(RailsFile::Controller { root, resource: resource.to_owned() })
        }
        "helpers" => {
            let resource = rest.strip_suffix("_helper.rb").filter(|r| *r != "application")?;
            Some(RailsFile::Helper { root, resource: resource.to_owned() })
        }
        "views" => {
            let (resource, file) = rest.rsplit_once('/')?;
            if resource == "layouts" || resource.starts_with("layouts/") {
                return None;
            }
            Some(RailsFile::View { root, resource: resource.to_owned(), file: file.to_owned() })
        }
        _ => {
            let model = rest.strip_suffix(".rb").filter(|m| !m.starts_with("concerns/"))?;
            Some(RailsFile::Model { root, model: model.to_owned() })
        }
    }
}

static DEF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*def\s+(?:self\.)?([A-Za-z_]\w*[!?]?)").unwrap());
static CLASS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*class\s").unwrap());

/// The method whose `def` is nearest above byte `offset` (the action at the caret).
pub fn action_at(text: &str, offset: usize) -> Option<String> {
    for line in text[..offset.min(text.len())].split('\n').rev() {
        if let Some(m) = DEF.captures(line) {
            return Some(m[1].to_owned());
        }
        if CLASS.is_match(line) {
            return None;
        }
    }
    None
}

/// The 0-based line of `def name` in `text`.
pub fn def_line(text: &str, name: &str) -> Option<u32> {
    text.split('\n').position(|l| DEF.captures(l).is_some_and(|m| &m[1] == name)).map(|i| i as u32)
}

/// The files (not folders) of `dir`, sorted; `None` when it doesn't exist.
fn list(dir: &str) -> Option<Vec<String>> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| !e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    Some(names)
}

fn target(path: String, group: Group) -> Target {
    Target { path: path.into(), group, line: None, label: None }
}

fn views(root: &str, resource: &str, action: Option<&str>) -> Vec<Target> {
    let dir = format!("{root}/app/views/{resource}");
    let names = list(&dir).unwrap_or_default();
    names
        .into_iter()
        .filter(|n| action.is_none_or(|a| n.starts_with(&format!("{a}."))))
        .map(|n| target(format!("{dir}/{n}"), Group::View))
        .collect()
}

fn existing(path: String, group: Group) -> Vec<Target> {
    if Path::new(&path).is_file() { vec![target(path, group)] } else { Vec::new() }
}

fn controller(root: &str, resource: &str, action: Option<&str>) -> Vec<Target> {
    let path = format!("{root}/app/controllers/{resource}_controller.rb");
    let Ok(text) = std::fs::read_to_string(&path) else { return Vec::new() };
    let line = action.and_then(|a| def_line(&text, a));
    let name = controller_name(resource);
    let label = match (line, action) {
        (Some(_), Some(a)) => format!("{name}#{a}"),
        _ => name,
    };
    vec![Target { path: path.into(), group: Group::Controller, line, label: Some(label) }]
}

fn last_segment(resource: &str) -> &str {
    resource.rsplit('/').next().unwrap_or(resource)
}

/// The Rails files related to `path` (`text` with the caret at byte `offset`), grouped as Rails names them.
pub fn targets(path: &Path, text: &str, offset: usize) -> Vec<Target> {
    let path = path.to_string_lossy().replace('\\', "/");
    let Some(file) = rails_file(&path) else { return Vec::new() };
    match file {
        RailsFile::Controller { root, resource } => {
            let action = action_at(text, offset);
            let model = singularize(last_segment(&resource));
            [
                views(&root, &resource, action.as_deref()),
                existing(format!("{root}/app/helpers/{resource}_helper.rb"), Group::Helper),
                existing(format!("{root}/app/models/{model}.rb"), Group::Model),
            ]
            .concat()
        }
        RailsFile::View { root, resource, file } => {
            let action = (!file.starts_with('_')).then(|| file.split('.').next().unwrap_or(&file).to_owned());
            [
                controller(&root, &resource, action.as_deref()),
                existing(format!("{root}/app/helpers/{resource}_helper.rb"), Group::Helper),
            ]
            .concat()
        }
        RailsFile::Helper { root, resource } => {
            [controller(&root, &resource, None), views(&root, &resource, None)].concat()
        }
        RailsFile::Model { root, model } => {
            let table = pluralize(last_segment(&model));
            let migration = Regex::new(&format!(r"^\d+_\w*(?:create|to)_{}\.rb$", regex::escape(&table))).unwrap();
            let migrations = list(&format!("{root}/db/migrate"))
                .unwrap_or_default()
                .into_iter()
                .filter(|n| migration.is_match(n))
                .map(|n| target(format!("{root}/db/migrate/{n}"), Group::Migration));
            controller(&root, &table, None).into_iter().chain(migrations).collect()
        }
    }
}

/// A reference Go to Declaration resolves by Rails conventions; `from..to` is the name's byte range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reference {
    Method { name: String, from: usize, to: usize },
    Action { resource: String, action: Option<String>, from: usize, to: usize },
}

static CALLBACK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:(?:prepend|append|skip)_)?(?:before|after|around)_[a-z_]+\b|^\s*(?:helper_method|validate|rescue_from|after_commit|after_rollback)\b").unwrap()
});
static SYMBOL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[^\w:]):([A-Za-z_]\w*[!?]?)").unwrap());
static ACTION_STRING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(["'])((?:[a-z0-9_]+/)*[a-z0-9_]+)#([a-z_]\w*[!?]?)["']"#).unwrap());
static RESOURCES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(resources?)\s+((?::[a-z_]\w*\s*,\s*)*:[a-z_]\w*)").unwrap());
static RESOURCE_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r":([a-z_]\w*)").unwrap());

static NAMESPACE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^\s*(?:namespace\s*\(?\s*[:"']([a-z_]\w*)|scope\b.*\bmodule:\s*[:"']([a-z_][\w/]*))"#).unwrap()
});

/// The controller folder the `namespace :admin` and `scope module: :admin` blocks around byte `line_start` of a
/// routes file give (`admin/`), read from their indentation.
fn namespace_at(text: &str, line_start: usize) -> String {
    let indent = |l: &str| l.len() - l.trim_start().len();
    let mut open: Vec<(usize, String)> = Vec::new();
    let pop_to = |open: &mut Vec<(usize, String)>, i: usize| {
        while open.last().is_some_and(|(at, _)| *at >= i) {
            open.pop();
        }
    };
    for line in text[..line_start].lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        pop_to(&mut open, indent(line));
        if let Some(m) = NAMESPACE.captures(line).filter(|_| t.ends_with(" do") || t.contains(" do |")) {
            let name = m.get(1).or(m.get(2)).map_or("", |g| g.as_str());
            open.push((indent(line), name.to_owned()));
        }
    }
    let line = text[line_start..].lines().next().unwrap_or("");
    pop_to(&mut open, indent(line));
    open.iter().map(|(_, n)| format!("{n}/")).collect()
}

/// The Rails reference at byte `offset`: in `config/routes*.rb` (`routes`) a controller action, inside its
/// `namespace` blocks, else a callback's method symbol.
pub fn reference_at(text: &str, offset: usize, routes: bool) -> Option<Reference> {
    let offset = offset.min(text.len());
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    let line = &text[start..end];
    let col = offset - start;
    if routes {
        let namespace = namespace_at(text, start);
        for m in ACTION_STRING.captures_iter(line) {
            let whole = m.get(0)?;
            // The quotes must match (the regex allows `"…'`).
            if m[1] != line[whole.end() - 1..whole.end()] {
                continue;
            }
            if col > whole.start() && col < whole.end() - 1 {
                return Some(Reference::Action {
                    resource: format!("{namespace}{}", &m[2]),
                    action: Some(m[3].to_owned()),
                    from: start + whole.start() + 1,
                    to: start + whole.end() - 1,
                });
            }
        }
        let r = RESOURCES.captures(line)?;
        let names = r.get(2)?;
        for s in RESOURCE_NAME.captures_iter(names.as_str()) {
            let sym = s.get(0)?;
            let from = names.start() + sym.start();
            if col >= from && col < from + sym.len() {
                let resource = if &r[1] == "resource" { pluralize(&s[1]) } else { s[1].to_owned() };
                let resource = format!("{namespace}{resource}");
                return Some(Reference::Action {
                    resource,
                    action: None,
                    from: start + from + 1,
                    to: start + from + sym.len(),
                });
            }
        }
        return None;
    }
    if !CALLBACK.is_match(line) {
        return None;
    }
    for m in SYMBOL.captures_iter(line) {
        let (whole, lead) = (m.get(0)?, m.get(1)?);
        let at = whole.start() + lead.len();
        if col >= at && col < whole.end() {
            return Some(Reference::Method { name: m[2].to_owned(), from: start + at + 1, to: start + whole.end() });
        }
    }
    None
}

/// `config/routes.rb` or a file of `config/routes/`.
pub fn is_routes(path: &Path) -> Option<PathBuf> {
    let s = path.to_string_lossy().replace('\\', "/");
    static ROUTES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/config/routes(?:/[^/]+)?\.rb$").unwrap());
    ROUTES.find(&s).map(|m| PathBuf::from(&s[..m.start()]))
}

/// Where Go to Declaration on `reference` in `path` (`text`) goes: the file and the 0-based line, with a label.
pub fn declaration(path: &Path, text: &str, reference: &Reference) -> Option<(PathBuf, u32, String)> {
    match reference {
        Reference::Method { name, .. } => {
            if let Some(line) = def_line(text, name) {
                return Some((path.to_path_buf(), line, name.clone()));
            }
            let s = path.to_string_lossy().replace('\\', "/");
            static APP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.*)/app/(controllers|models)/").unwrap());
            let m = APP.captures(&s)?;
            let base = match &m[2] {
                "models" => format!("{}/app/models/application_record.rb", &m[1]),
                _ => format!("{}/app/controllers/application_controller.rb", &m[1]),
            };
            let base_text = std::fs::read_to_string(&base).ok()?;
            Some((base.into(), def_line(&base_text, name)?, name.clone()))
        }
        Reference::Action { resource, action, .. } => {
            let root = is_routes(path)?;
            let controller = root.join(format!("app/controllers/{resource}_controller.rb"));
            let text = std::fs::read_to_string(&controller).ok()?;
            let name = controller_name(resource);
            match action {
                Some(a) => Some((controller, def_line(&text, a)?, format!("{name}#{a}"))),
                None => Some((controller, 0, name)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTROLLER: &str = "class Admin::UsersController < ApplicationController
  before_action :load_user

  def index
    @users = User.all
  end

  def show
  end
end
";

    fn app() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            ("app/views/admin/users/index.html.erb", ""),
            ("app/views/admin/users/show.html.erb", ""),
            ("app/views/admin/users/_form.html.erb", ""),
            ("app/helpers/admin/users_helper.rb", ""),
            ("app/models/user.rb", ""),
            ("app/controllers/admin/users_controller.rb", CONTROLLER),
            ("app/controllers/people_controller.rb", ""),
            ("app/controllers/users_controller.rb", "class UsersController\nend\n"),
            ("db/migrate/20240101000000_create_users.rb", ""),
            ("db/migrate/20240102000000_add_email_to_users.rb", ""),
            ("db/migrate/20240103_create_posts.rb", ""),
        ];
        for (name, text) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    #[test]
    fn inflects_and_names() {
        assert_eq!(pluralize("user"), "users");
        assert_eq!(pluralize("category"), "categories");
        assert_eq!(pluralize("box"), "boxes");
        assert_eq!(pluralize("person"), "people");
        assert_eq!(singularize("users"), "user");
        assert_eq!(singularize("categories"), "category");
        assert_eq!(singularize("addresses"), "address");
        assert_eq!(singularize("people"), "person");
        assert_eq!(controller_name("admin/order_items"), "Admin::OrderItemsController");
    }

    #[test]
    fn classifies_files_under_app() {
        assert_eq!(
            rails_file("/app/app/controllers/admin/users_controller.rb"),
            Some(RailsFile::Controller { root: "/app".into(), resource: "admin/users".into() })
        );
        assert!(
            matches!(rails_file("/app/app/views/users/index.html.erb"), Some(RailsFile::View { file, .. }) if file == "index.html.erb")
        );
        assert_eq!(rails_file("/app/app/views/layouts/application.html.erb"), None);
        assert_eq!(rails_file("/app/app/controllers/application_controller.rb"), None);
        assert_eq!(rails_file("/app/app/models/concerns/taggable.rb"), None);
        assert_eq!(rails_file("/app/lib/tasks/x.rb"), None);
    }

    #[test]
    fn finds_the_action_at_the_caret() {
        assert_eq!(action_at(CONTROLLER, CONTROLLER.find("User.all").unwrap()).as_deref(), Some("index"));
        assert_eq!(action_at(CONTROLLER, CONTROLLER.find("before_action").unwrap()), None);
    }

    #[test]
    fn goes_from_an_action_to_its_views_and_from_a_controller_to_all_of_them_its_helper_and_model() {
        let dir = app();
        let root = dir.path();
        let path = root.join("app/controllers/admin/users_controller.rb");
        let at = CONTROLLER.find("User.all").unwrap();
        let found = targets(&path, CONTROLLER, at);
        let want = [
            ("app/views/admin/users/index.html.erb", Group::View),
            ("app/helpers/admin/users_helper.rb", Group::Helper),
            ("app/models/user.rb", Group::Model),
        ];
        assert_eq!(found, want.map(|(p, g)| target(root.join(p).to_string_lossy().into_owned(), g)));
        let all = targets(&path, CONTROLLER, 0);
        let views: Vec<String> = all
            .iter()
            .filter(|t| t.group == Group::View)
            .map(|t| t.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(views, ["_form.html.erb", "index.html.erb", "show.html.erb"]);
    }

    #[test]
    fn goes_from_a_view_to_its_action() {
        let dir = app();
        let root = dir.path();
        let found = targets(&root.join("app/views/admin/users/show.html.erb"), "", 0);
        assert_eq!(
            found[0],
            Target {
                path: root.join("app/controllers/admin/users_controller.rb"),
                group: Group::Controller,
                line: Some(7),
                label: Some("Admin::UsersController#show".into()),
            }
        );
        let partial = targets(&root.join("app/views/admin/users/_form.html.erb"), "", 0);
        assert_eq!((partial[0].line, partial[0].label.as_deref()), (None, Some("Admin::UsersController")));
    }

    #[test]
    fn goes_from_a_model_to_its_controller_and_migrations() {
        let dir = app();
        let found = targets(&dir.path().join("app/models/user.rb"), "", 0);
        let names: Vec<(Group, String)> =
            found.iter().map(|t| (t.group, t.path.file_name().unwrap().to_string_lossy().into_owned())).collect();
        assert_eq!(
            names,
            [
                (Group::Controller, "users_controller.rb".to_owned()),
                (Group::Migration, "20240101000000_create_users.rb".to_owned()),
                (Group::Migration, "20240102000000_add_email_to_users.rb".to_owned()),
            ]
        );
    }

    fn at(text: &str, routes: bool) -> Option<Reference> {
        let offset = text.find('|').unwrap();
        reference_at(&text.replace('|', ""), offset, routes)
    }

    fn name(r: Option<Reference>) -> Option<String> {
        match r? {
            Reference::Method { name, .. } => Some(name),
            Reference::Action { resource, action, .. } => Some(format!("{resource}#{}", action.unwrap_or_default())),
        }
    }

    #[test]
    fn reads_method_symbols_in_callbacks() {
        assert_eq!(
            at("  before_action :load_|user, only: [:show]", false),
            Some(Reference::Method { name: "load_user".into(), from: 17, to: 26 })
        );
        assert_eq!(name(at("  before_action :load_user, if: :ad|min?", false)).as_deref(), Some("admin?"));
        assert_eq!(name(at("  skip_before_action :auth|enticate!", false)).as_deref(), Some("authenticate!"));
        assert_eq!(name(at("  helper_method :current|_user", false)).as_deref(), Some("current_user"));
        assert_eq!(name(at("  validate :email_|format", false)).as_deref(), Some("email_format"));
        assert_eq!(at("  has_many :po|sts", false), None);
        assert_eq!(at("  before_action Foo::Ba|r", false), None);
    }

    #[test]
    fn reads_controller_actions_in_routes() {
        assert_eq!(name(at("  get \"login\", to: \"sess|ions#new\"", true)).as_deref(), Some("sessions#new"));
        assert_eq!(name(at("  get '/x' => 'admin/rep|orts#index'", true)).as_deref(), Some("admin/reports#index"));
        assert_eq!(name(at("  resources :pho|tos", true)).as_deref(), Some("photos#"));
        assert_eq!(name(at("  resources :users, :pos|ts", true)).as_deref(), Some("posts#"));
        assert_eq!(name(at("  resource :prof|ile", true)).as_deref(), Some("profiles#"));
        assert_eq!(name(at("  root 'pages#ho|me'", true)).as_deref(), Some("pages#home"));
        assert_eq!(at("  mount Sidekiq::W|eb", true), None);
    }

    #[test]
    fn routes_inside_namespace_blocks_name_their_controllers_folder() {
        let routes = "Rails.application.routes.draw do\n  namespace :admin do\n    resources :us|ers\n    \
                      get \"stats\", to: \"rep|orts#index\"\n    scope module: :v1 do\n      resources :to|kens\n    end\n  \
                      end\n  resources :pho|tos\nend\n";
        let marks: Vec<usize> = routes.match_indices('|').map(|(i, _)| i).collect();
        let text = routes.replace('|', "");
        let names: Vec<String> =
            marks.iter().enumerate().map(|(n, at)| name(reference_at(&text, at - n, true)).unwrap()).collect();
        assert_eq!(names, ["admin/users#", "admin/reports#index", "admin/v1/tokens#", "photos#"]);
    }

    #[test]
    fn routes_and_callbacks_lead_to_the_methods() {
        let dir = app();
        let root = dir.path();
        std::fs::write(
            root.join("app/controllers/application_controller.rb"),
            "class ApplicationController\n  def load_user\n  end\nend\n",
        )
        .unwrap();
        let routes = root.join("config/routes.rb");
        let text = "Rails.application.routes.draw do\n  get \"users/:id\", to: \"admin/users#show\"\nend\n";
        let reference = reference_at(text, text.find("#show").unwrap(), true).unwrap();
        let (path, line, label) = declaration(&routes, text, &reference).unwrap();
        assert_eq!(
            (path, line, label.as_str()),
            (root.join("app/controllers/admin/users_controller.rb"), 7, "Admin::UsersController#show")
        );
        let controller = root.join("app/controllers/admin/users_controller.rb");
        let reference = reference_at(CONTROLLER, CONTROLLER.find(":load_user").unwrap() + 2, false).unwrap();
        let (path, line, _) = declaration(&controller, CONTROLLER, &reference).unwrap();
        assert_eq!((path, line), (root.join("app/controllers/application_controller.rb"), 1), "from the base class");
    }
}
