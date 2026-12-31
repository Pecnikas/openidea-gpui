; A line of a recipe without a shebang goes to the shell on its own.
((recipe_body !shebang (recipe_line (text) @injection.content)) (#set! injection.language "bash"))
((backtick (command_content) @injection.content) (#set! injection.language "bash"))
