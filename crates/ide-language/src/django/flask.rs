//! The `template_folder` of Flask and Quart applications and blueprints.

use super::library::parse;
use std::path::{Component, Path, PathBuf};
use tree_sitter::Node;

fn joined(base: &Path, folder: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for part in base.join(folder.replace('\\', "/")).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// The folder a call names, when it is written out.
fn folder<'a>(call: Node, text: &'a str) -> Option<&'a str> {
    let function = call.child_by_field_name("function")?;
    let name = function.child_by_field_name("attribute").unwrap_or(function);
    if !matches!(&text[name.byte_range()], "Flask" | "Quart" | "Blueprint") {
        return None;
    }
    let arguments = call.child_by_field_name("arguments")?;
    let mut cursor = arguments.walk();
    let argument = arguments
        .named_children(&mut cursor)
        .find(|a| a.child_by_field_name("name").is_some_and(|n| &text[n.byte_range()] == "template_folder"))?;
    let value = argument.child_by_field_name("value").filter(|v| v.kind() == "string")?;
    let own = text[value.byte_range()].trim_start_matches(['r', 'R', 'u', 'U']);
    let quote = own.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let own = own.strip_prefix(quote)?.strip_suffix(quote)?;
    (!own.is_empty() && !own.contains(['\n', quote])).then_some(own)
}

/// The template folders the Python file `path` declares, those that are relative from the folder of the file.
pub fn template_folders(path: &Path, text: &str) -> Vec<PathBuf> {
    fn read(node: Node, text: &str, base: &Path, out: &mut Vec<PathBuf>) {
        if node.kind() == "call"
            && let Some(folder) = folder(node, text)
        {
            out.push(joined(base, folder));
        }
        let mut cursor = node.walk();
        node.named_children(&mut cursor).for_each(|child| read(child, text, base, out));
    }
    let mut out = Vec::new();
    if text.contains("template_folder")
        && let (Some(tree), Some(base)) = (parse(text), path.parent())
    {
        read(tree.root_node(), text, base, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applications_and_blueprints_name_their_template_folder() {
        let of = |text: &str| template_folders(Path::new("/p/shop/app.py"), text);
        assert_eq!(of("app = Flask(__name__, template_folder='views')"), [Path::new("/p/shop/views")]);
        assert_eq!(of("app = quart.Quart(__name__, template_folder=r\"../pages/\")"), [Path::new("/p/pages")]);
        assert_eq!(
            of(
                "a = Blueprint('a', __name__,\n    template_folder='a')\nb = flask.Blueprint('b', template_folder='b/c')"
            ),
            [Path::new("/p/shop/a"), Path::new("/p/shop/b/c")]
        );
        for text in [
            "app = Flask(__name__, template_folder=folder)",
            "app = Flask(__name__, template_folder=f'{x}')",
            "app = Other(template_folder='views')",
            "# Flask(template_folder='views')",
            "app = Flask(__name__)",
        ] {
            assert!(of(text).is_empty(), "{text}");
        }
    }
}
