//! `language-servers`, `project-structure` and `plugin-apis`.

use crate::wit_host::*;

/// The longest method name and params a plugin may send a language server.
pub(crate) const MAX_LSP_METHOD: usize = 256;

pub(crate) const MAX_LSP_PARAMS: usize = 1 << 20;

impl bindings::openidea::plugin::plugin_apis::Host for StoreData {
    fn call(
        &mut self,
        project: Resource<ProjectRes>,
        api: String,
        method: String,
        params: Option<String>,
    ) -> Fallible<String> {
        // While it answers a call itself, only the APIs that one lists. Otherwise the host
        // decides: it also knows whether the other plugin is there.
        if self.answering
            && let Err(e) = self.require(Capability::PluginApi(api.clone()))
        {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let token = self.cancel.token();
        let timeout = self.io_timeout();
        let outcome = self.host.plugin_api_call(&self.invocation, &root, &api, &method, params, &token, timeout);
        if outcome.is_err() {
            self.grant_io_error_grace();
        }
        Ok(outcome.map_err(to_wit))
    }
}

impl bindings::openidea::plugin::language_servers::Host for StoreData {
    fn request(
        &mut self,
        project: Resource<ProjectRes>,
        server: String,
        method: String,
        params: Option<String>,
    ) -> Fallible<String> {
        self.lsp_call(project, server, method, params, false)
    }
    fn notify(
        &mut self,
        project: Resource<ProjectRes>,
        server: String,
        method: String,
        params: Option<String>,
    ) -> Fallible<()> {
        Ok(self.lsp_call(project, server, method, params, true)?.map(|_| ()))
    }
    fn definition(
        &mut self,
        project: Resource<ProjectRes>,
        path: String,
        at: wit::Position,
    ) -> Fallible<Vec<wit::Location>> {
        if let Err(e) = self.require(Capability::CodeSemantics) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let at = ide_core::Pos { line: at.line, col: at.character };
        let result = self.host.lsp_definition(&root, &path, at, &self.cancel.token(), self.io_timeout());
        if result.is_err() {
            self.grant_io_error_grace();
        }
        Ok(result
            .map(|locs| {
                locs.into_iter()
                    .map(|l| wit::Location { path: to_ipc(&l.path), range: range_to_wit(&l.range) })
                    .collect()
            })
            .map_err(to_wit))
    }
    fn type_definition(
        &mut self,
        project: Resource<ProjectRes>,
        path: String,
        at: wit::Position,
    ) -> Fallible<Vec<wit::Location>> {
        if let Err(e) = self.require(Capability::CodeSemantics) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let at = ide_core::Pos { line: at.line, col: at.character };
        let result = self.host.lsp_type_definition(&root, &path, at, &self.cancel.token(), self.io_timeout());
        if result.is_err() {
            self.grant_io_error_grace();
        }
        Ok(result
            .map(|locs| {
                locs.into_iter()
                    .map(|l| wit::Location { path: to_ipc(&l.path), range: range_to_wit(&l.range) })
                    .collect()
            })
            .map_err(to_wit))
    }
    fn implementations(
        &mut self,
        project: Resource<ProjectRes>,
        path: String,
        at: wit::Position,
    ) -> Fallible<Vec<wit::Location>> {
        if let Err(e) = self.require(Capability::CodeSemantics) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let at = ide_core::Pos { line: at.line, col: at.character };
        let result = self.host.lsp_implementations(&root, &path, at, &self.cancel.token(), self.io_timeout());
        if result.is_err() {
            self.grant_io_error_grace();
        }
        Ok(result
            .map(|locs| {
                locs.into_iter()
                    .map(|l| wit::Location { path: to_ipc(&l.path), range: range_to_wit(&l.range) })
                    .collect()
            })
            .map_err(to_wit))
    }
    fn references(
        &mut self,
        project: Resource<ProjectRes>,
        path: String,
        at: wit::Position,
        limit: u32,
    ) -> Fallible<Vec<wit::Location>> {
        if let Err(e) = self.require(Capability::CodeSemantics) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let at = ide_core::Pos { line: at.line, col: at.character };
        let result = self.host.lsp_references(
            &root,
            &path,
            at,
            limit.min(500) as usize,
            &self.cancel.token(),
            self.io_timeout(),
        );
        if result.is_err() {
            self.grant_io_error_grace();
        }
        Ok(result
            .map(|locs| {
                locs.into_iter()
                    .map(|l| wit::Location { path: to_ipc(&l.path), range: range_to_wit(&l.range) })
                    .collect()
            })
            .map_err(to_wit))
    }
    fn hover_info(
        &mut self,
        project: Resource<ProjectRes>,
        path: String,
        at: wit::Position,
    ) -> Fallible<Option<String>> {
        if let Err(e) = self.require(Capability::CodeSemantics) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let at = ide_core::Pos { line: at.line, col: at.character };
        let result = self.host.lsp_hover_info(&root, &path, at, &self.cancel.token(), self.io_timeout());
        if result.is_err() {
            self.grant_io_error_grace();
        }
        Ok(result.map_err(to_wit))
    }
    fn document_symbols(
        &mut self,
        project: Resource<ProjectRes>,
        path: String,
    ) -> Fallible<Vec<workspace::SymbolInfo>> {
        if let Err(e) = self.require(Capability::CodeSemantics) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let result = self.host.lsp_document_symbols(&root, &path, &self.cancel.token(), self.io_timeout());
        if result.is_err() {
            self.grant_io_error_grace();
        }
        Ok(result
            .map(|symbols| {
                symbols
                    .into_iter()
                    .map(|s| workspace::SymbolInfo {
                        name: s.name,
                        kind: s.kind,
                        container: s.container,
                        location: wit::Location {
                            path: to_ipc(&s.location.path),
                            range: range_to_wit(&s.location.range),
                        },
                    })
                    .collect()
            })
            .map_err(to_wit))
    }
}

/// The most files in one plugin's script libraries for a project.
const MAX_SCRIPT_LIBRARIES: usize = 1_000;

impl bindings::openidea::plugin::project_structure::Host for StoreData {
    fn set(
        &mut self,
        project: Resource<ProjectRes>,
        structure: bindings::openidea::plugin::project_structure::Structure,
    ) -> Fallible<()> {
        if let Err(e) = self.require(Capability::ProjectStructure) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let structure = crate::StructureContribution {
            source_roots: structure.source_roots,
            test_roots: structure.test_roots,
            resource_roots: structure.resource_roots,
            test_resource_roots: structure.test_resource_roots,
            excluded: structure.excluded,
            libraries: structure
                .libraries
                .into_iter()
                .map(|l| crate::StructureLibrary {
                    name: l.name,
                    classes: l.classes,
                    sources: l.sources,
                    javadocs: l.javadocs,
                    scope: l.scope,
                })
                .collect(),
            modules: structure
                .modules
                .into_iter()
                .map(|m| crate::StructureModule {
                    path: m.path,
                    jdk: m.jdk,
                    language_level: m.language_level,
                    dependencies: m
                        .dependencies
                        .into_iter()
                        .map(|d| crate::StructureDependency {
                            kind: d.kind,
                            target: d.target,
                            scope: d.scope,
                            exported: d.exported,
                        })
                        .collect(),
                })
                .collect(),
        };
        Ok(self.host.set_project_structure(&root, structure).map_err(to_wit))
    }

    fn set_script_libraries(
        &mut self,
        project: Resource<ProjectRes>,
        libraries: bindings::openidea::plugin::project_structure::ScriptLibraries,
    ) -> Fallible<()> {
        if let Err(e) = self.host.require_api("project-structure.set-script-libraries", 26) {
            return Ok(Err(to_wit(e)));
        }
        if let Err(e) = self.require(Capability::ProjectStructure) {
            return Ok(Err(e));
        }
        if libraries.files.len() > MAX_SCRIPT_LIBRARIES {
            return Ok(Err(wit::Error::Invalid(format!("at most {MAX_SCRIPT_LIBRARIES} script library files"))));
        }
        let root = self.table.get(&project)?.root.clone();
        let files = match libraries.files.iter().map(|path| self.library_file(&root, path)).collect() {
            Ok(files) => files,
            Err(e) => return Ok(Err(e)),
        };
        let libraries = crate::ScriptLibraries { files, lib: libraries.lib, shared_globals: libraries.shared_globals };
        Ok(self.host.set_script_libraries(&root, libraries).map_err(to_wit))
    }
}
