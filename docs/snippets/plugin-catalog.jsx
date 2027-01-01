// The plugins of plugins/official/ that are more than API examples, as their plugin.toml describes them.
export const pluginCatalog = {
  "plugins": [
    {
      "id": "openidea.ai-completion",
      "name": "AI Completion",
      "version": "0.1.1",
      "description": "Inline code suggestions (ghost text) from a local model (Ollama) or OpenAI, as you type.",
      "publisher": "openidea",
      "official": true,
      "categories": [
        "ai"
      ]
    },
    {
      "id": "openidea.checkstyle",
      "name": "Checkstyle",
      "version": "0.1.1",
      "description": "Checks Java files with Checkstyle when you save them: problems in the editor and the Problems view, quick fixes for tabs, trailing spaces and missing final newlines.",
      "publisher": "openidea",
      "official": true,
      "categories": [
        "linters"
      ]
    },
    {
      "id": "openidea.csv-editor",
      "name": "CSV Editor",
      "version": "0.1.0",
      "description": "Edit CSV and TSV files as a table. Edits go to the file's text, so the text view follows and undo is shared.",
      "publisher": "openidea",
      "official": true,
      "categories": [
        "tools"
      ]
    },
    {
      "id": "openidea.git-toolbox",
      "name": "Git Toolbox",
      "version": "0.1.0",
      "description": "Fetches your repositories in the background and shows the branch with how far it is ahead of and behind its upstream in the status bar.",
      "publisher": "openidea",
      "official": true,
      "categories": [
        "vcs"
      ]
    },
    {
      "id": "openidea.gpui",
      "name": "GPUI Actions",
      "version": "0.2.0",
      "description": "Links the actions of a GPUI application: gutter arrows lead from an action to its key bindings, handlers and menu items, from a key binding to the handlers and from a handler to the keys. Marks a key bound to two actions in one context. Brings live templates for views, components, actions and tests.",
      "publisher": "openidea",
      "official": true,
      "categories": [
        "frameworks"
      ]
    },
    {
      "id": "openidea.graphviz",
      "name": "Graphviz",
      "version": "0.1.0",
      "description": "Graphviz DOT files (.dot, .gv) with a live preview beside the text: rendered as you type with any layout engine, syntax errors in the editor and the Problems view, export to SVG and PNG.",
      "publisher": "openidea",
      "official": true,
      "categories": [
        "languages",
        "tools"
      ]
    },
    {
      "id": "openidea.harbor-night",
      "name": "Harbor Night",
      "version": "0.1.0",
      "description": "A dark theme: slate surfaces, a teal accent and a warm syntax palette.",
      "publisher": "openidea",
      "official": true,
      "categories": [
        "themes"
      ]
    },
    {
      "id": "openidea.key-promoter",
      "name": "Key Promoter",
      "version": "0.1.0",
      "description": "Shows the keyboard shortcut of an action you ran with the mouse, and counts how often you could have used it.",
      "publisher": "openidea",
      "official": true,
      "categories": [
        "tools"
      ]
    },
    {
      "id": "openidea.license-header",
      "name": "License Header",
      "version": "0.1.0",
      "description": "Keeps a copyright and SPDX license header at the top of source files: files without one are reported when they open, a quick fix adds it, and a project scan lists every file that still needs one.",
      "publisher": "openidea",
      "official": true,
      "categories": [
        "tools"
      ]
    },
    {
      "id": "openidea.material-icons",
      "name": "Material Icons",
      "version": "0.1.0",
      "description": "Colourful file and folder icons on the Material palette: 100+ icons for languages, well-known files and project folders.",
      "publisher": "openidea",
      "official": true,
      "categories": [
        "icon-themes"
      ]
    },
    {
      "id": "openidea.mybatis",
      "name": "MyBatis Navigator",
      "version": "0.4.3",
      "description": "Jumps between MyBatis mapper interfaces and their XML statements, resultMaps, sql/include fragments, namespaces or annotation SQL (gutter arrows and Go to Definition), completes statement and sql ids and #{parameters}.",
      "publisher": "openidea",
      "official": true,
      "categories": [
        "frameworks"
      ]
    },
    {
      "id": "openidea.regex-tester",
      "name": "Regex Tester",
      "version": "0.1.0",
      "description": "Try a regular expression against sample text: matches highlighted as you type, capture groups, and a replacement preview. Takes the editor's selection as the text.",
      "publisher": "openidea",
      "official": true,
      "categories": [
        "tools"
      ]
    },
    {
      "id": "openidea.solidity",
      "name": "Solidity",
      "version": "0.1.0",
      "description": "Solidity support: file detection, highlighting, structure view and folding, plus the Solidity language server when it is installed.",
      "publisher": "openidea",
      "official": true,
      "categories": [
        "languages"
      ]
    },
    {
      "id": "openidea.string-tools",
      "name": "String Tools",
      "version": "0.1.0",
      "description": "Case conversion (camelCase, snake_case, kebab-case…), encoding (Base64, URL, HTML, JSON), line sorting and more, on every selection at once.",
      "publisher": "openidea",
      "official": true,
      "categories": [
        "tools"
      ]
    }
  ]
};
