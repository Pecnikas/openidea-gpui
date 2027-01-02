"""openidea.java.updateProjectConfigurations answers with an error when Gradle fails, and without one when it imports.

python3 project-update.py /path/to/jdtls /path/to/gradle-home (JDT LS 1.63.0 on the `java` of PATH; JAVA_HOME for Gradle)
"""
import os
import pathlib
import sys
import tempfile

root = pathlib.Path(__file__).resolve().parents[2]
sys.path.append(str(root / 'jvm-inspect/tests'))
sys.dont_write_bytecode = True
from jdtls_harness import check, launch_jdtls, stop_jdtls, wait_ready

UPDATE = 'openidea.java.updateProjectConfigurations'
SETTINGS = '''rootProject.name = 'app'
if (new File(settingsDir, 'fail').exists()) throw new GradleException('asked to fail')
'''

with tempfile.TemporaryDirectory(prefix='openidea-project-update-') as tmp:
    work = pathlib.Path(tmp).resolve()
    project = work / 'app'
    (project / 'src/main/java').mkdir(parents=True)
    (project / 'src/main/java/A.java').write_text('class A {}\n')
    (project / 'settings.gradle').write_text(SETTINGS)
    (project / 'build.gradle').write_text("plugins { id 'java' }\n")
    gradle = {'home': sys.argv[2], 'wrapper': {'enabled': False}, 'java': {'home': os.environ['JAVA_HOME']}}
    process, lsp = launch_jdtls(pathlib.Path(sys.argv[1]).resolve(), work)
    try:
        bundle = root / 'java-usages/openidea-java-usages.jar'
        lsp.request('initialize', {
            'processId': os.getpid(), 'rootUri': project.as_uri(),
            'capabilities': {'workspace': {'executeCommand': {}}},
            'initializationOptions': {'bundles': [str(bundle)], 'settings': {'java': {'import': {'gradle': gradle}}}},
            'workspaceFolders': [{'uri': project.as_uri(), 'name': 'app'}]}, timeout=180)
        wait_ready(lsp)

        def update():
            files = [(project / name).as_uri() for name in ('settings.gradle', 'build.gradle')]
            return lsp.request('workspace/executeCommand', {'command': UPDATE, 'arguments': files}, 180).get('error')

        check('an import that works has no error', update() is None)
        (project / 'fail').touch()
        error = update()
        check('a failed import is an error', error is not None and 'asked to fail' in str(error), error)
        (project / 'fail').unlink()
        check('the next import that works has none', update() is None)
    finally:
        stop_jdtls(process, lsp)
