//! `build`: dependencies, SDKs, artifacts and Maven.

use crate::wit_host::*;

impl build::Host for StoreData {
    fn dependencies(
        &mut self,
        project: Resource<ProjectRes>,
        module: Option<String>,
    ) -> Fallible<Vec<build::DependencyNode>> {
        if let Err(e) = self.require(Capability::BuildRead) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        Ok(self
            .host
            .build_dependencies(&root, module.as_deref())
            .map(|nodes| {
                nodes
                    .into_iter()
                    .map(|n| build::DependencyNode {
                        group: n.group,
                        artifact: n.artifact,
                        version: n.version,
                        scope: n.scope,
                        status: match n.status {
                            crate::DependencyStatus::Resolved => build::DependencyStatus::Resolved,
                            crate::DependencyStatus::OmittedForConflict => build::DependencyStatus::OmittedForConflict,
                            crate::DependencyStatus::OmittedForDuplicate => {
                                build::DependencyStatus::OmittedForDuplicate
                            }
                            crate::DependencyStatus::VersionManaged => build::DependencyStatus::VersionManaged,
                        },
                        requested_version: n.requested_version,
                        parent: n.parent,
                    })
                    .collect()
            })
            .map_err(to_wit))
    }

    fn sdks(&mut self, project: Resource<ProjectRes>, kind: Option<String>) -> Fallible<Vec<build::SdkInfo>> {
        if let Err(e) = self.require(Capability::BuildRead) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        Ok(self
            .host
            .build_sdks(&root, kind.as_deref())
            .map(|sdks| {
                sdks.into_iter()
                    .map(|s| build::SdkInfo {
                        kind: s.kind,
                        name: s.name,
                        path: s.path,
                        version: s.version,
                        source: s.source,
                        home: s.home,
                        active: s.active,
                    })
                    .collect()
            })
            .map_err(to_wit))
    }

    fn artifacts(&mut self, project: Resource<ProjectRes>) -> Fallible<Vec<build::ArtifactInfo>> {
        if let Err(e) = self.require(Capability::BuildRead) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        Ok(self
            .host
            .build_artifacts(&root)
            .map(|artifacts| {
                artifacts
                    .into_iter()
                    .map(|a| build::ArtifactInfo {
                        id: a.id,
                        origin: match a.origin {
                            crate::ArtifactOrigin::BuildModel => build::ArtifactOrigin::BuildModel,
                            crate::ArtifactOrigin::ProjectStructure => build::ArtifactOrigin::ProjectStructure,
                        },
                        tool: a.tool,
                        name: a.name,
                        kind: match a.kind {
                            crate::ArtifactKind::Jar => build::ArtifactKind::Jar,
                            crate::ArtifactKind::War => build::ArtifactKind::War,
                            crate::ArtifactKind::WarExploded => build::ArtifactKind::WarExploded,
                        },
                        module: a.module,
                        output_directory: a.output_directory,
                        main_class: a.main_class,
                        include_libraries: a.include_libraries,
                    })
                    .collect()
            })
            .map_err(to_wit))
    }

    fn maven_projects(&mut self, project: Resource<ProjectRes>) -> Fallible<Vec<build::MavenProjectInfo>> {
        if let Err(e) = self.require(Capability::BuildRead) {
            return Ok(Err(e));
        }
        if let Err(e) = self.host.require_api("build.maven-projects", 23) {
            return Ok(Err(to_wit(e)));
        }
        let root = self.table.get(&project)?.root.clone();
        Ok(self
            .host
            .build_maven_projects(&root)
            .map(|projects| {
                projects
                    .into_iter()
                    .map(|p| build::MavenProjectInfo {
                        pom: p.pom,
                        dir: p.dir,
                        group_id: p.group_id,
                        artifact_id: p.artifact_id,
                        version: p.version,
                        packaging: p.packaging,
                        display_name: p.display_name,
                        parent: p.parent,
                        modules: p.modules,
                        aggregated: p.aggregated,
                        plugins: p
                            .plugins
                            .into_iter()
                            .map(|pl| build::MavenPluginInfo {
                                group_id: pl.group_id,
                                artifact_id: pl.artifact_id,
                                version: pl.version,
                                prefix: pl.prefix,
                                goals: pl.goals,
                            })
                            .collect(),
                        profiles: p.profiles,
                        synced: p.synced,
                        stale: p.stale,
                    })
                    .collect()
            })
            .map_err(to_wit))
    }

    fn maven_dependencies(
        &mut self,
        project: Resource<ProjectRes>,
        pom: String,
    ) -> Fallible<Vec<build::MavenDependencyNode>> {
        if let Err(e) = self.require(Capability::BuildRead) {
            return Ok(Err(e));
        }
        if let Err(e) = self.host.require_api("build.maven-dependencies", 23) {
            return Ok(Err(to_wit(e)));
        }
        if pom.trim().is_empty() || pom.len() > 4096 || pom.contains('\0') {
            return Ok(Err(wit::Error::Invalid("invalid pom path".into())));
        }
        let root = self.table.get(&project)?.root.clone();
        Ok(self
            .host
            .build_maven_dependencies(&root, &pom)
            .map(|nodes| {
                nodes
                    .into_iter()
                    .map(|n| build::MavenDependencyNode {
                        group: n.group,
                        artifact: n.artifact,
                        version: n.version,
                        kind: n.kind,
                        classifier: n.classifier,
                        scope: n.scope,
                        optional: n.optional,
                        status: match n.status {
                            crate::DependencyStatus::Resolved => build::DependencyStatus::Resolved,
                            crate::DependencyStatus::OmittedForConflict => build::DependencyStatus::OmittedForConflict,
                            crate::DependencyStatus::OmittedForDuplicate => {
                                build::DependencyStatus::OmittedForDuplicate
                            }
                            crate::DependencyStatus::VersionManaged => build::DependencyStatus::VersionManaged,
                        },
                        requested_version: n.requested_version,
                        size_bytes: n.size_bytes,
                        parent: n.parent,
                    })
                    .collect()
            })
            .map_err(to_wit))
    }

    fn reload_maven(&mut self) -> Fallible<()> {
        if let Err(e) = self.require(Capability::BuildRun) {
            return Ok(Err(e));
        }
        if let Err(e) = self.host.require_api("build.reload-maven", 23) {
            return Ok(Err(to_wit(e)));
        }
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        Ok(self.host.build_reload_maven(self.window()?, &self.cancel.token(), self.remaining()).map_err(to_wit))
    }

    fn run_maven(&mut self, request: build::MavenRunRequest) -> Fallible<()> {
        if let Err(e) = self.require(Capability::BuildRun) {
            return Ok(Err(e));
        }
        if let Err(e) = self.host.require_api("build.run-maven", 23) {
            return Ok(Err(to_wit(e)));
        }
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        if request.pom.trim().is_empty() || request.pom.len() > 4096 || request.pom.contains('\0') {
            return Ok(Err(wit::Error::Invalid("invalid pom path".into())));
        }
        if request.goals.is_empty()
            || request.goals.len() > 128
            || request.goals.iter().any(|g| g.trim().is_empty() || g.len() > 4096 || g.contains(['\0', '\r', '\n']))
        {
            return Ok(Err(wit::Error::Invalid("invalid Maven goals".into())));
        }
        if let Some(ref name) = request.name
            && (name.trim().is_empty() || name.len() > crate::runtime::MAX_TITLE || name.contains(['\0', '\r', '\n']))
        {
            return Ok(Err(wit::Error::Invalid("invalid configuration name".into())));
        }
        let req = crate::MavenRunRequest {
            pom: request.pom,
            goals: request.goals,
            debug: request.debug,
            name: request.name,
            save_configuration: request.save_configuration,
        };
        Ok(self.host.build_run_maven(self.window()?, req, &self.cancel.token(), self.remaining()).map_err(to_wit))
    }
}
