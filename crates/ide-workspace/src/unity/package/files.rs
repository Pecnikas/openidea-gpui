//! The files of the OpenIDEA package for Unity (`toolkits/unity/editor`) that go into a project.

macro_rules! files {
    ($($path:literal,)*) => {
        /// Each with its path in the package. `Tests~` stays in the repository. `package.json` comes last: without it
        /// Unity takes a folder that was not written to the end for no package.
        pub(super) const FILES: &[(&str, &[u8])] =
            &[$(($path, include_bytes!(concat!("../../../../../toolkits/unity/editor/", $path)))),*];
    };
}

files![
    "Editor.meta",
    "Editor/Discovery.cs",
    "Editor/Discovery.cs.meta",
    "Editor/EditorConnection.cs",
    "Editor/EditorConnection.cs.meta",
    "Editor/FileUtility.cs",
    "Editor/FileUtility.cs.meta",
    "Editor/OpenIdea.Unity.Editor.asmdef",
    "Editor/OpenIdea.Unity.Editor.asmdef.meta",
    "Editor/OpenIdeaEditor.cs",
    "Editor/OpenIdeaEditor.cs.meta",
    "Editor/ProjectGeneration.meta",
    "Editor/ProjectGeneration/AssemblyNameProvider.cs",
    "Editor/ProjectGeneration/AssemblyNameProvider.cs.meta",
    "Editor/ProjectGeneration/FileIOProvider.cs",
    "Editor/ProjectGeneration/FileIOProvider.cs.meta",
    "Editor/ProjectGeneration/GUIDProvider.cs",
    "Editor/ProjectGeneration/GUIDProvider.cs.meta",
    "Editor/ProjectGeneration/ProjectGeneration.cs",
    "Editor/ProjectGeneration/ProjectGeneration.cs.meta",
    "Editor/ProjectGeneration/ProjectGenerationFlag.cs",
    "Editor/ProjectGeneration/ProjectGenerationFlag.cs.meta",
    "Editor/ProjectGeneration/ProjectProperties.cs",
    "Editor/ProjectGeneration/ProjectProperties.cs.meta",
    "Editor/ProjectGeneration/SdkStyleProjectGeneration.cs",
    "Editor/ProjectGeneration/SdkStyleProjectGeneration.cs.meta",
    "Editor/ProjectGeneration/TypeCacheHelper.cs",
    "Editor/ProjectGeneration/TypeCacheHelper.cs.meta",
    "Editor/Solution.cs",
    "Editor/Solution.cs.meta",
    "Editor/SolutionParser.cs",
    "Editor/SolutionParser.cs.meta",
    "Editor/SolutionProjectEntry.cs",
    "Editor/SolutionProjectEntry.cs.meta",
    "Editor/SolutionProperties.cs",
    "Editor/SolutionProperties.cs.meta",
    "Editor/UnityInstallation.cs",
    "Editor/UnityInstallation.cs.meta",
    "LICENSE",
    "LICENSE.meta",
    "README.md",
    "README.md.meta",
    "Third Party Notices.md",
    "Third Party Notices.md.meta",
    "package.json.meta",
    "package.json",
];
