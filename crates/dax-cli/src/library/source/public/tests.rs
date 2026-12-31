use super::*;
use crate::library::run;
use dax_contract::library::LibraryReport;
use serde_json::json;
use std::{fs, path::Path};

const COMMIT: &str = "1234567890123456789012345678901234567890";

const V1: &str = "function 'Lab.Double' = (x) => x * 2\n\tannotation DAXLIB_PackageId = Lab\n\tannotation DAXLIB_PackageVersion = 1.0.0\n";

fn catalog() -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    for v in ["1.0.0", "1.2.0", "1.10.0-beta", "1.10.0"] {
        let root = format!("packages/l/lab/{v}");
        files.insert(
            format!("{root}/manifest.daxlib"),
            json!({"id":"Lab","version":v}).to_string(),
        );
        files.insert(format!("{root}/lib/functions.tmdl"), V1.replace("1.0.0", v));
    }
    files.insert(
        "packages/l/lab/1.0.0/README.md".into(),
        "## License\n\nSynthetic notice\n## More\nNot part of the license".into(),
    );
    files.insert("packages/l/lab/1.2.0/LICENSE".into(), "New notice".into());
    files.insert(
        "packages/l/lab/1.0.0/tests/suite.json".into(),
        "invalid".into(),
    );
    files
}

fn model() -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    fs::write(
        folder.path().join("database.tmdl"),
        "database Test\n\tcompatibilityLevel: 1702\n",
    )
    .unwrap();
    folder
}

fn invoke(
    folder: &Path,
    args: &[&str],
    files: Option<&BTreeMap<String, String>>,
) -> Result<LibraryReport, String> {
    let mut input = vec![args[0].to_owned(), folder.display().to_string()];
    input.extend(args[1..].iter().map(|s| s.to_string()));
    run(&input, |revision| {
        assert_eq!(
            revision,
            if args.contains(&COMMIT) {
                COMMIT
            } else {
                "main"
            }
        );
        Ok(Source {
            location: URL.into(),
            commit: Some(COMMIT.into()),
            files: Files::Git(files.expect("unexpected network access").clone()),
        })
    })
}

#[test]
fn git_reads_only_requested_release_inputs_and_relevant_version_manifests() {
    let repo = tempfile::tempdir().unwrap();
    let folder = repo.path();
    let git = |args: &[&str]| {
        let result = git::git(folder)
            .args([
                "-c",
                "core.hooksPath=disabled",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    };
    git(&["init", "--template="]);
    for (name, text) in catalog() {
        let path = folder.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fs::write(folder.join("packages/l/lab/1.2.0/LICENSE"), [0xff]).unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "synthetic releases"]);
    let commit = git::commit(folder, "HEAD").unwrap();
    let blobs = git::regular_blobs(folder, &commit).unwrap();
    let source = Source {
        location: URL.into(),
        commit: Some(commit),
        files: Files::Registry { repo, blobs },
    };
    let dir = model();
    let mut inventory = crate::library::ModelFiles::open(dir.path())
        .unwrap()
        .inventory()
        .unwrap();
    inventory.libraries = invoke(
        dir.path(),
        &["install", "daxlib:Lab@1.0.0"],
        Some(&catalog()),
    )
    .unwrap()
    .proposed;
    assert!(release(&source, "Lab", "1.0.0").is_ok());
    assert!(release(&source, "Lab", "1.2.0").is_err());
    check(Ok(&source), &mut inventory);
    assert!(inventory.update_errors.is_empty());
    assert_eq!(inventory.updates.unwrap()["Lab"], "1.10.0");
}

#[test]
fn failed_or_partial_update_checks_keep_local_edits_and_valid_releases() {
    let dir = model();
    let model = dir.path();
    let mut files = catalog();
    invoke(
        model,
        &["install", "daxlib:Lab@1.0.0", "--write"],
        Some(&files),
    )
    .unwrap();
    fs::write(model.join("functions.tmdl"), V1.replace("* 2", "* 3")).unwrap();
    let offline = run(
        &[
            "status".into(),
            model.display().to_string(),
            "--check-updates".into(),
        ],
        |_| Err("Git unavailable".into()),
    )
    .unwrap();
    assert_eq!(offline.outcome.exit_code(), 1);
    assert_eq!(offline.models[0].edited, ["Lab.Double"]);
    assert!(offline.models[0].updates.is_none());
    assert_eq!(offline.models[0].update_errors["Lab"], "Git unavailable");
    for bad in ["not-semver", "1.10.0"] {
        files.insert(format!("packages/l/lab/{bad}/manifest.daxlib"), "{".into());
        let report = invoke(model, &["status", "--check-updates"], Some(&files)).unwrap();
        assert_eq!(report.outcome.exit_code(), 1);
        let result = &report.models[0];
        assert_eq!(result.edited, ["Lab.Double"]);
        assert!(result.update_errors.contains_key("Lab"));
        assert_eq!(
            result.updates.as_ref().unwrap()["Lab"],
            if bad == "1.10.0" {
                "1.10.0-beta"
            } else {
                "1.10.0"
            }
        );
    }
}

#[test]
fn reject_ranges_before_fetch_and_verify_the_published_manifest() {
    let dir = model();
    let model = dir.path();
    for spec in ["daxlib:Lab", "daxlib:Lab@^1.0.0", "daxlib:../Lab@1.0.0"] {
        assert!(invoke(model, &["install", spec], None).is_err());
    }
    let private = tempfile::tempdir().unwrap();
    fs::write(
        private.path().join("manifest.daxlib"),
        r#"{"id":"Private","version":"1","daxlibDependencies":{"Lab":"latest"}}"#,
    )
    .unwrap();
    let error = invoke(
        model,
        &[
            "install",
            private.path().to_str().unwrap(),
            "--daxlib",
            "main",
        ],
        None,
    )
    .unwrap_err();
    assert!(error.contains("exact DAX Lib version"), "{error}");
    let mut files = catalog();
    files.insert(
        "packages/l/lab/1.0.0/manifest.daxlib".into(),
        r#"{"id":"Wrong","version":"1.0.0"}"#.into(),
    );
    let error = invoke(
        model,
        &["install", "daxlib:Lab@1.0.0", "--write"],
        Some(&files),
    )
    .unwrap_err();
    assert!(error.contains("found Wrong@1.0.0"), "{error}");
    assert!(!model.join("functions.tmdl").exists());
}

#[test]
fn adopt_without_rewriting_then_update_preserving_lineage_and_check_offline_drift() {
    let dir = model();
    let model = dir.path();
    let functions = model.join("functions.tmdl");
    let original = V1
        .replace("PackageId = Lab", "PackageId=Lab")
        .replacen("\n", "\n\tlineageTag: deployed\n\n", 1)
        .replace('\n', "\r\n");
    fs::write(&functions, &original).unwrap();
    let mut files = catalog();
    fs::write(
        model.join("partial.tmdl"),
        "function 'Lab.Double'\n\tisHidden\n",
    )
    .unwrap();
    let error = invoke(
        model,
        &["install", "daxlib:Lab@1.0.0", "--write"],
        Some(&files),
    )
    .unwrap_err();
    assert!(error.contains("outside functions.tmdl"), "{error}");
    fs::remove_file(model.join("partial.tmdl")).unwrap();
    let preview = invoke(model, &["install", "daxlib:lab@1.0.0"], Some(&files)).unwrap();
    assert!(preview.changes.is_empty());
    assert!(!model.join("daxwright.lock.json").exists());
    let report = invoke(
        model,
        &["install", "daxlib:Lab@1.0.0", "--git", COMMIT, "--write"],
        Some(&files),
    )
    .unwrap();
    assert!(report.written, "{report:?}");
    assert_eq!(fs::read_to_string(&functions).unwrap(), original);
    let status = invoke(model, &["status"], None).unwrap();
    let entry = &status.models[0].libraries["Lab"];
    assert_eq!(entry.commit.as_deref(), Some(COMMIT));
    assert_eq!(entry.license, "Synthetic notice");
    assert_eq!(entry.source, URL);
    assert_eq!(entry.daxlib_sha256.as_ref().unwrap().len(), 64);
    assert!(status.models[0].updates.is_none());
    assert!(status.models[0].edited.is_empty());
    fs::write(
        &functions,
        original.replace("PackageId=Lab", "PackageId=Other"),
    )
    .unwrap();
    let edited = invoke(model, &["status"], None).unwrap();
    assert_eq!(edited.models[0].edited, ["Lab.Double"]);
    fs::write(&functions, &original).unwrap();
    let online = invoke(model, &["status", "--check-updates"], Some(&files)).unwrap();
    assert_eq!(online.models[0].updates.as_ref().unwrap()["Lab"], "1.10.0");
    files.insert(
        "packages/l/lab/1.2.0/lib/functions.tmdl".into(),
        V1.replace("1.0.0", "1.2.0")
            .replace("Lab.Double", "Lab.DOUBLE"),
    );
    let update = invoke(
        model,
        &["update", "daxlib:Lab@1.2.0", "--write"],
        Some(&files),
    )
    .unwrap();
    assert!(update.written, "{update:?}");
    assert_eq!(update.proposed["Lab"].license, "New notice");
    let installed = fs::read_to_string(&functions).unwrap();
    assert!(installed.contains("lineageTag: deployed\r\n"));
    assert!(installed.contains("DAXLIB_PackageVersion = 1.2.0"));
    fs::write(&functions, installed.replace("* 2", "* 3")).unwrap();
    let status = invoke(model, &["status"], None).unwrap();
    assert_eq!(status.models[0].edited, ["Lab.DOUBLE"]);
    assert!(invoke(model, &["update", "daxlib:Lab@1.10.0", "--write"], None).is_err());
}

#[test]
fn refuse_lookalikes_changed_releases_and_broken_callers_before_writing() {
    let dir = model();
    let model = dir.path();
    let functions = model.join("functions.tmdl");
    let mut files = catalog();
    let install = ["install", "daxlib:Lab@1.0.0", "--write"];
    for local in [V1.replace("* 2", "* 3"), V1.replace("1.0.0", "1.1.0")] {
        fs::write(&functions, &local).unwrap();
        assert!(
            invoke(model, &install, Some(&files))
                .unwrap_err()
                .contains("Cannot adopt")
        );
        assert_eq!(fs::read_to_string(&functions).unwrap(), local);
    }
    fs::remove_file(&functions).unwrap();
    let path = "packages/l/lab/1.0.0/lib/functions.tmdl";
    files.insert(path.into(), V1.replace("1.0.0", "2.0.0"));
    assert!(
        invoke(model, &install, Some(&files))
            .unwrap_err()
            .contains("annotations")
    );
    files.insert(path.into(), V1.replace("= Lab", "= lab"));
    fs::create_dir(model.join("tests")).unwrap();
    let suite = model.join("tests/suite.json");
    fs::write(&suite, "{}").unwrap();
    let blocked = invoke(model, &install, Some(&files)).unwrap();
    assert!(blocked.tests["model"].error.is_some());
    assert!(!blocked.written);
    fs::remove_file(suite).unwrap();
    assert!(invoke(model, &install, Some(&files)).unwrap().written);
    let before = fs::read_to_string(&functions).unwrap();
    assert!(before.contains("DAXLIB_PackageId = lab"));
    files.insert(path.into(), V1.replace("* 2", "* 3"));
    assert!(
        invoke(model, &["update", install[1], "--write"], Some(&files))
            .unwrap_err()
            .contains("fingerprint")
    );
    fs::write(
        model.join("T.tmdl"),
        "table T\n\tmeasure M = Lab.Double(2)\n",
    )
    .unwrap();
    files.insert(
        "packages/l/lab/1.2.0/lib/functions.tmdl".into(),
        V1.replace("1.0.0", "1.2.0").replace("(x)", "(x,y)"),
    );
    let result = invoke(
        model,
        &["update", "daxlib:Lab@1.2.0", "--write"],
        Some(&files),
    )
    .unwrap();
    assert_eq!(result.outcome.exit_code(), 2);
    assert!(!result.written);
    assert_eq!(fs::read_to_string(&functions).unwrap(), before);
}

#[test]
fn public_consumers_must_move_a_shared_pin_together() {
    let dir = model();
    let model = dir.path();
    let mut files = catalog();
    for id in ["First", "Second"] {
        for v in ["1.0.0", "1.2.0"] {
            let root = format!("{}{v}", directory(id).unwrap());
            files.insert(
                format!("{root}/manifest.daxlib"),
                json!({"id":id,"version":v,"dependencies":[{"id":"Lab","version":v}]}).to_string(),
            );
            files.insert(
                format!("{root}/lib/functions.tmdl"),
                V1.replace("Lab", id)
                    .replace("1.0.0", v)
                    .replace("x * 2", "Lab.Double(x)"),
            );
        }
        assert!(
            invoke(
                model,
                &["install", &format!("daxlib:{id}@1.0.0"), "--write"],
                Some(&files)
            )
            .unwrap()
            .written
        );
    }
    let first = "daxlib:First@1.2.0";
    assert!(
        invoke(model, &["update", first], Some(&files))
            .unwrap_err()
            .contains("Second requires Lab")
    );
    let updated = invoke(
        model,
        &["update", first, "--with", "daxlib:Second@1.2.0", "--write"],
        Some(&files),
    )
    .unwrap();
    assert!(updated.written, "{updated:?}");
    assert_eq!(updated.proposed.len(), 3);
    assert!(updated.proposed.values().all(|p| p.version == "1.2.0"));
}

#[test]
fn private_pins_require_explicit_fetch_and_constrain_transitive_public_updates() {
    let dir = model();
    let model = dir.path();
    let private_dir = tempfile::tempdir().unwrap();
    let bundle = private_dir.path();
    fs::create_dir_all(bundle.join("lib")).unwrap();
    fs::write(
        bundle.join("manifest.daxlib"),
        r#"{"id":"Private","version":"1","daxlibDependencies":{"bridge":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(
        bundle.join("lib/functions.tmdl"),
        "function Local = (x) => Bridge.Call(x)\n",
    )
    .unwrap();
    let private = bundle.to_str().unwrap();
    let mut files = catalog();
    files.insert(
        "packages/b/bridge/1.0.0/manifest.daxlib".into(),
        r#"{"id":"Bridge","version":"1.0.0","dependencies":[{"id":"lab","version":"1.0.0"}]}"#
            .into(),
    );
    files.insert(
        "packages/b/bridge/1.0.0/lib/functions.tmdl".into(),
        V1.replace("Lab.Double", "Bridge.Call")
            .replace("= Lab", "= Bridge")
            .replace("x * 2", "Lab.Double(x)"),
    );
    assert!(
        invoke(model, &["install", private], None)
            .unwrap_err()
            .contains("--daxlib")
    );
    let install = invoke(
        model,
        &["install", private, "--daxlib", COMMIT, "--write"],
        Some(&files),
    )
    .unwrap();
    assert!(install.written, "{install:?}");
    assert_eq!(install.proposed["Bridge"].dependencies["Lab"], "1.0.0");
    assert_eq!(install.proposed["Private"].dependencies["Bridge"], "1.0.0");
    assert_eq!(install.proposed["Bridge"].license, "unknown");
    assert!(
        !invoke(model, &["update", private, "--write"], None)
            .unwrap()
            .written
    );
    let error = invoke(
        model,
        &["update", "daxlib:Lab@1.2.0", "--write"],
        Some(&files),
    )
    .unwrap_err();
    assert!(
        error.contains("Bridge requires Lab version 1.0.0"),
        "{error}"
    );
    fs::write(
        bundle.join("manifest.daxlib"),
        r#"{"id":"Private","version":"2","daxlibDependencies":{"Bridge":"1.0.0","Lab":"1.2.0"}}"#,
    )
    .unwrap();
    let conflict = invoke(
        model,
        &["update", private, "--daxlib", "main"],
        Some(&files),
    )
    .unwrap_err();
    assert!(
        conflict.contains("Conflicting DAX Lib versions"),
        "{conflict}"
    );
}
