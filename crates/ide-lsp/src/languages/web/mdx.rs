//! `@mdx-js/language-server` up to 0.6 answers for the JSX of a page through TypeScript. 0.7 removed that: it runs, but
//! hover, completion and checks of components get no answer.

use crate::LspManager;
use ide_core::IdeEvent;
use serde_json::Value;

const SERVER: &str = "mdx-language-server";

const MESSAGE: &str = "This version of the MDX language server has no TypeScript support, so components and expressions in .mdx files get no hover, completion or checks. Install @mdx-js/language-server@0.6.4.";

impl LspManager {
    /// `capabilities`: what the server `name` answered to `initialize`. Only TypeScript gives a page signature help.
    pub(crate) fn check_mdx_typescript(&self, name: &str, capabilities: &Value) {
        if name == SERVER && capabilities.get("signatureHelpProvider").is_none() && self.first_message(SERVER, MESSAGE)
        {
            self.sink.emit(IdeEvent::LanguageServerWarning {
                name: SERVER.into(),
                message: MESSAGE.into(),
                install_tool: SERVER.into(),
            });
        }
    }
}
