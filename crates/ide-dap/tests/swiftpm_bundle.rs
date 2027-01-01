//! The test bundle of a SwiftPM launch, asked of a stand-in `swift`. One test in this file: it changes `PATH`.
#![cfg(unix)]

use serde_json::json;

#[tokio::test]
async fn the_bundle_comes_from_the_folder_swift_names() {
    let tmp = tempfile::tempdir().unwrap();
    let package = tmp.path().join("tally");
    let swift = tmp.path().join("bin/swift");
    std::fs::create_dir_all(swift.parent().unwrap()).unwrap();
    // Warnings come before the path; the options of the build decide the folder.
    let script = "#!/bin/sh\necho 'warning: a manifest warning'\n\
                  case \"$*\" in *'-c release'*) echo .build/release ;; *) echo .build/out/Products/Debug ;; esac\n";
    ide_core::script::write_executable_script(&swift, script);
    let path = std::env::var("PATH").unwrap();
    // SAFETY: the only test of this process, before anything reads the variable.
    unsafe { std::env::set_var("PATH", format!("{}:{path}", swift.parent().unwrap().display())) };
    let (new, old) = (package.join(".build/out/Products/Debug"), package.join(".build/release"));
    for bundle in [new.join("TallyTests.xctest"), new.join("OtherTests.xctest"), old.join("TallyPackageTests.xctest")] {
        std::fs::create_dir_all(bundle).unwrap();
    }
    let cancel = ide_core::CancellationToken::new();
    let built = async |build: &[&str], binary: bool| {
        let spm = json!({
            "product": "TallyPackageTests.xctest", "testModule": "TallyTests", "buildArgs": build, "testBinary": binary,
        });
        ide_dap::swiftpm::program(&package, &spm, &cancel).await.unwrap()
    };
    assert_eq!(built(&[], false).await, new.join("TallyTests.xctest"));
    assert_eq!(built(&[], true).await, new.join("TallyTests.xctest/Contents/MacOS/TallyTests"));
    assert_eq!(built(&["-c", "release"], false).await, old.join("TallyPackageTests.xctest"));
}
