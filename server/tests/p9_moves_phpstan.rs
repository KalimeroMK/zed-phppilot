//! Moving a class file (namespace, class name, imports and references), and
//! PHPStan findings as editor diagnostics.

use phppilot::framework::extra_index::psr4_roots;
use phppilot::index::ProjectIndex;
use phppilot::lsp::{
    LspOptions, PhpstanMode, phpstan_diagnostics, phpstan_target, rename_files_edits,
};
use phppilot::moves::{
    apply_edits, class_moves, expand_renames, fqcn_for_path, namespace_moves, plan_class_moves,
    position_at,
};
use phppilot::quality::{AnalysisFinding, findings_for_file, parse_phpstan_output};
use phppilot::setup::record_declined_setup;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tempfile::{TempDir, tempdir};
use tower_lsp::lsp_types::{NumberOrString, Url};

fn write(root: &Path, rel: &str, body: &str) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, body).unwrap();
    path
}

fn project() -> TempDir {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "composer.json",
        r#"{"autoload": {"psr-4": {"App\\": "src/"}}, "autoload-dev": {"psr-4": {"App\\Tests\\": "tests/"}}}"#,
    );
    write(
        root,
        "src/Service/Mailer.php",
        "<?php\n\nnamespace App\\Service;\n\nuse App\\Dto\\Message;\n\n/** Sends a Message through a Transport. */\nfinal class Mailer\n{\n    public function __construct(private Transport $transport) {}\n\n    public static function make(): self\n    {\n        return new Mailer(new Transport());\n    }\n\n    public function send(Message $m): void {}\n}\n",
    );
    write(
        root,
        "src/Service/Transport.php",
        "<?php\n\nnamespace App\\Service;\n\nclass Transport\n{\n    public function mailer(): Mailer\n    {\n        return Mailer::make();\n    }\n}\n",
    );
    write(
        root,
        "src/Dto/Message.php",
        "<?php\n\nnamespace App\\Dto;\n\nclass Message {}\n",
    );
    write(
        root,
        "src/Controller/HomeController.php",
        "<?php\n\nnamespace App\\Controller;\n\nuse App\\Dto\\Message;\nuse App\\Service\\Mailer;\n\nclass HomeController\n{\n    /** @var Mailer|null */\n    private ?Mailer $mailer;\n\n    public function index(): void\n    {\n        $name = Mailer::class;\n        $other = \\App\\Service\\Mailer::make();\n        $mailerName = 'Mailer';\n    }\n}\n",
    );
    write(
        root,
        "src/Controller/GroupController.php",
        "<?php\n\nnamespace App\\Controller;\n\nuse App\\Service\\{Mailer, Transport as T};\n\nclass GroupController\n{\n    public function __construct(Mailer $m, T $t) {}\n}\n",
    );
    write(
        root,
        "src/Controller/AliasController.php",
        "<?php\n\nnamespace App\\Controller;\n\nuse App\\Service\\Mailer as Post;\n\nclass AliasController\n{\n    public function __construct(Post $m) {}\n}\n",
    );
    write(
        root,
        "config/services.yaml",
        "services:\n    App\\Service\\Mailer:\n        arguments: ['@App\\Service\\Transport']\n    App\\Service\\MailerFactory: ~\n",
    );
    write(
        root,
        "config/web.php",
        "<?php\n\nreturn [\n    'mailer' => ['class' => 'App\\Service\\Mailer'],\n    'other' => [\"class\" => \"App\\\\Service\\\\Mailer\"],\n];\n",
    );
    dir
}

/// Plans the move of `from` to `to` and returns every changed file's new text.
fn moved(root: &Path, renames: &[(&str, &str)]) -> BTreeMap<String, String> {
    let roots = psr4_roots(root);
    let read = |p: &Path| fs::read_to_string(p).ok();
    let pairs: Vec<(PathBuf, PathBuf)> = renames
        .iter()
        .map(|(a, b)| (root.join(a), root.join(b)))
        .collect();
    let files = expand_renames(&pairs);
    let moves = class_moves(&roots, &files, &read);
    let namespaces = namespace_moves(&roots, &pairs);
    plan_class_moves(root, &roots, &moves, &namespaces, &read)
        .into_iter()
        .map(|(path, edits)| {
            let text = fs::read_to_string(&path).unwrap();
            (
                path.strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
                apply_edits(&text, &edits),
            )
        })
        .collect()
}

#[test]
fn a_path_maps_to_the_class_the_psr4_map_gives_it() {
    let dir = project();
    let root = dir.path();
    let roots = psr4_roots(root);
    assert_eq!(
        fqcn_for_path(&roots, &root.join("src/Service/Mailer.php")).as_deref(),
        Some("App\\Service\\Mailer")
    );
    assert_eq!(
        fqcn_for_path(&roots, &root.join("tests/Unit/FooTest.php")).as_deref(),
        Some("App\\Tests\\Unit\\FooTest")
    );
    assert_eq!(fqcn_for_path(&roots, &root.join("config/web.php")), None);
    assert_eq!(
        fqcn_for_path(&roots, &root.join("src/Service/mail-er.php")),
        None
    );
    assert_eq!(
        fqcn_for_path(&roots, &root.join("src/Service/Mailer.twig")),
        None
    );
}

#[test]
fn moving_a_class_to_another_namespace_updates_it_and_its_users() {
    let dir = project();
    let out = moved(
        dir.path(),
        &[("src/Service/Mailer.php", "src/Mail/Mailer.php")],
    );

    let own = &out["src/Service/Mailer.php"];
    assert!(own.contains("namespace App\\Mail;"), "{own}");
    // `Transport` stayed behind in the old namespace, so it is imported now.
    assert!(
        own.contains("use App\\Dto\\Message;\nuse App\\Service\\Transport;"),
        "{own}"
    );
    assert!(own.contains("final class Mailer"), "{own}");

    // A neighbour that used the class without an import gets one.
    let transport = &out["src/Service/Transport.php"];
    assert!(
        transport.contains("namespace App\\Service;\n\nuse App\\Mail\\Mailer;"),
        "{transport}"
    );

    let home = &out["src/Controller/HomeController.php"];
    assert!(home.contains("use App\\Mail\\Mailer;"), "{home}");
    assert!(home.contains("\\App\\Mail\\Mailer::make()"), "{home}");
    assert!(!home.contains("App\\Service\\Mailer"), "{home}");

    let group = &out["src/Controller/GroupController.php"];
    assert!(
        group.contains("use App\\Service\\{Transport as T};\nuse App\\Mail\\Mailer;"),
        "{group}"
    );

    let alias = &out["src/Controller/AliasController.php"];
    assert!(alias.contains("use App\\Mail\\Mailer as Post;"), "{alias}");
    assert!(alias.contains("Post $m"), "{alias}");

    let yaml = &out["config/services.yaml"];
    assert!(yaml.contains("    App\\Mail\\Mailer:\n"), "{yaml}");
    // A longer class name that only starts the same way is not touched.
    assert!(yaml.contains("App\\Service\\MailerFactory: ~"), "{yaml}");
    assert!(yaml.contains("@App\\Service\\Transport"), "{yaml}");

    let config = &out["config/web.php"];
    assert!(
        config.contains("'class' => 'App\\Mail\\Mailer'"),
        "{config}"
    );
    assert!(
        config.contains("\"class\" => \"App\\\\Mail\\\\Mailer\""),
        "{config}"
    );

    assert!(!out.contains_key("src/Dto/Message.php"));
}

#[test]
fn renaming_a_class_file_in_place_renames_the_class_and_its_references() {
    let dir = project();
    let out = moved(
        dir.path(),
        &[("src/Service/Mailer.php", "src/Service/Postman.php")],
    );

    let own = &out["src/Service/Mailer.php"];
    assert!(own.contains("namespace App\\Service;"), "{own}");
    assert!(own.contains("final class Postman"), "{own}");
    assert!(
        own.contains("return new Postman(new Transport());"),
        "{own}"
    );
    assert!(!own.contains("use App\\Service\\Transport;"), "{own}");

    let transport = &out["src/Service/Transport.php"];
    assert!(
        transport.contains("public function mailer(): Postman"),
        "{transport}"
    );
    assert!(transport.contains("return Postman::make();"), "{transport}");
    assert!(!transport.contains("use App"), "{transport}");

    let home = &out["src/Controller/HomeController.php"];
    assert!(home.contains("use App\\Service\\Postman;"), "{home}");
    assert!(home.contains("/** @var Postman|null */"), "{home}");
    assert!(home.contains("private ?Postman $mailer;"), "{home}");
    assert!(home.contains("$name = Postman::class;"), "{home}");
    assert!(home.contains("\\App\\Service\\Postman::make()"), "{home}");
    // A variable and a plain string that merely contain the word stay.
    assert!(home.contains("$mailerName = 'Mailer';"), "{home}");

    // An aliased import keeps its alias; only the path changes.
    let alias = &out["src/Controller/AliasController.php"];
    assert!(
        alias.contains("use App\\Service\\Postman as Post;"),
        "{alias}"
    );

    let group = &out["src/Controller/GroupController.php"];
    assert!(
        group.contains("use App\\Service\\{Transport as T};\nuse App\\Service\\Postman;"),
        "{group}"
    );
    assert!(group.contains("Postman $m, T $t"), "{group}");
}

#[test]
fn moving_a_directory_moves_every_class_in_it_together() {
    let dir = project();
    write(
        dir.path(),
        "src/Service/helpers.php",
        "<?php\n\nnamespace App\\Service;\n\nfunction helper(): void {}\n",
    );
    let web = dir.path().join("config/web.php");
    let text = fs::read_to_string(&web).unwrap().replace(
        "];",
        "    'controllers' => 'App\\Service\\Http',\n    'locator' => 'App\\ServiceLocator',\n];",
    );
    fs::write(&web, text).unwrap();
    let out = moved(dir.path(), &[("src/Service", "src/Infra/Mail")]);

    let mailer = &out["src/Service/Mailer.php"];
    assert!(mailer.contains("namespace App\\Infra\\Mail;"), "{mailer}");
    // Both classes moved to the same namespace: no import between them.
    assert!(!mailer.contains("Transport;"), "{mailer}");
    let transport = &out["src/Service/Transport.php"];
    assert!(
        transport.contains("namespace App\\Infra\\Mail;"),
        "{transport}"
    );
    assert!(!transport.contains("use App"), "{transport}");

    let group = &out["src/Controller/GroupController.php"];
    assert!(
        group.contains("use App\\Infra\\Mail\\Mailer;\nuse App\\Infra\\Mail\\Transport as T;"),
        "{group}"
    );
    assert!(!group.contains("App\\Service"), "{group}");

    // A file of the directory that holds no class still changes namespace,
    // and so does the namespace where it is written out as a string.
    let helpers = &out["src/Service/helpers.php"];
    assert!(helpers.contains("namespace App\\Infra\\Mail;"), "{helpers}");
    let config = &out["config/web.php"];
    assert!(
        config.contains("'controllers' => 'App\\Infra\\Mail\\Http'"),
        "{config}"
    );
    assert!(config.contains("'App\\ServiceLocator'"), "{config}");

    let yaml = &out["config/services.yaml"];
    assert!(yaml.contains("    App\\Infra\\Mail\\Mailer:"), "{yaml}");
    assert!(yaml.contains("'@App\\Infra\\Mail\\Transport'"), "{yaml}");
}

#[test]
fn files_that_do_not_follow_the_psr4_map_are_left_alone() {
    let dir = project();
    let root = dir.path();
    // The namespace does not match the directory.
    write(
        root,
        "src/Legacy/Odd.php",
        "<?php\n\nnamespace Vendor\\Other;\n\nclass Odd {}\n",
    );
    assert!(moved(root, &[("src/Legacy/Odd.php", "src/Service/Odd.php")]).is_empty());
    // Out of the map, and into it from outside.
    assert!(moved(root, &[("src/Service/Mailer.php", "lib/Mailer.php")]).is_empty());
    assert!(moved(root, &[("config/web.php", "src/Service/Web.php")]).is_empty());
    // A file that is not PHP.
    write(root, "src/Service/notes.md", "Mailer");
    assert!(moved(root, &[("src/Service/notes.md", "src/Mail/notes.md")]).is_empty());
}

#[test]
fn positions_count_utf16_units() {
    let text = "<?php\n// ключ 🙂 x\n";
    let offset = text.find('x').unwrap();
    assert_eq!(position_at(text, offset), (1, 11));
    assert_eq!(position_at(text, 0), (0, 0));
}

/// A Symfony project with a template that a controller renders and another
/// template extends.
fn symfony_project() -> TempDir {
    let dir = project();
    let root = dir.path();
    write(
        root,
        "composer.json",
        r#"{"require": {"symfony/framework-bundle": "^7.0"}, "autoload": {"psr-4": {"App\\": "src/"}}}"#,
    );
    write(root, "bin/console", "#!/usr/bin/env php\n");
    write(
        root,
        "templates/base.html.twig",
        "{% block body %}{% endblock %}\n",
    );
    write(
        root,
        "templates/blog/show.html.twig",
        "{% extends 'base.html.twig' %}\n{% include 'blog/_meta.html.twig' %}\n",
    );
    write(root, "templates/blog/_meta.html.twig", "<p>meta</p>\n");
    write(
        root,
        "src/Controller/BlogController.php",
        "<?php\n\nnamespace App\\Controller;\n\nclass BlogController\n{\n    public function show()\n    {\n        return $this->render('blog/show.html.twig');\n    }\n}\n",
    );
    dir
}

#[test]
fn moving_a_twig_template_updates_where_it_is_rendered_and_included() {
    let dir = symfony_project();
    let root = dir.path();
    let mut index = ProjectIndex::new(root.to_path_buf());

    let changes = rename_files_edits(
        &mut index,
        &[(
            root.join("templates/blog/show.html.twig"),
            root.join("templates/post/view.html.twig"),
        )],
        true,
    );
    let ctrl = Url::from_file_path(root.join("src/Controller/BlogController.php")).unwrap();
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(changes[&ctrl].len(), 1);
    assert_eq!(changes[&ctrl][0].new_text, "post/view.html.twig");
    assert_eq!(changes[&ctrl][0].range.start.line, 8);

    // A whole template directory: the include inside the moved file follows.
    let changes = rename_files_edits(
        &mut index,
        &[(root.join("templates/blog"), root.join("templates/post"))],
        true,
    );
    let show = Url::from_file_path(root.join("templates/blog/show.html.twig")).unwrap();
    assert_eq!(changes[&ctrl][0].new_text, "post/show.html.twig");
    assert_eq!(changes[&show].len(), 1);
    assert_eq!(changes[&show][0].new_text, "post/_meta.html.twig");
    assert_eq!(changes[&show][0].range.start.line, 1);
}

#[test]
fn class_moves_can_be_left_to_another_server() {
    let dir = symfony_project();
    let root = dir.path();
    let mut index = ProjectIndex::new(root.to_path_buf());
    let rename = [(
        root.join("src/Service/Mailer.php"),
        root.join("src/Mail/Mailer.php"),
    )];
    assert!(rename_files_edits(&mut index, &rename, false).is_empty());

    let changes = rename_files_edits(&mut index, &rename, true);
    let own = Url::from_file_path(root.join("src/Service/Mailer.php")).unwrap();
    let namespace = changes[&own]
        .iter()
        .find(|e| e.new_text == "App\\Mail")
        .expect("the namespace edit");
    assert_eq!(
        (namespace.range.start.line, namespace.range.start.character),
        (2, 10)
    );
    assert_eq!(namespace.range.end.character, 21);
}

#[test]
fn initialization_options_choose_phpstan_mode_and_class_moves() {
    let read = |v: Value| LspOptions::from_initialization_options(Some(&v));
    assert_eq!(
        LspOptions::from_initialization_options(None),
        LspOptions::default()
    );
    assert_eq!(LspOptions::default().phpstan, PhpstanMode::OnOpenAndSave);
    assert!(LspOptions::default().move_classes);
    assert_eq!(read(json!({"phpstan": false})).phpstan, PhpstanMode::Off);
    assert_eq!(read(json!({"phpstan": "off"})).phpstan, PhpstanMode::Off);
    assert_eq!(
        read(json!({"phpstan": "onSave"})).phpstan,
        PhpstanMode::OnSave
    );
    assert_eq!(
        read(json!({"phpstan": true})).phpstan,
        PhpstanMode::OnOpenAndSave
    );
    assert!(!read(json!({"moveClasses": false})).move_classes);
    assert!(read(json!({"moveClasses": "no"})).move_classes);
}

#[test]
fn phpstan_findings_become_diagnostics_for_the_analysed_file_only() {
    let out = r#"Note: Using configuration file /var/www/html/phpstan.neon.
{"totals":{"errors":0,"file_errors":3},"files":{
 "/var/www/html/src/Service/Mailer.php":{"errors":2,"messages":[
   {"message":"Method App\\Service\\Mailer::send() has no return type.","line":4,"ignorable":true,"identifier":"missingType.return"},
   {"message":"Unreachable statement.","line":99,"ignorable":true}]},
 "/var/www/html/src/Other/Mailer.php":{"errors":1,"messages":[{"message":"Elsewhere.","line":1}]},
 "/var/www/html/src/Service/Sends.php (in context of class App\\Service\\Mailer)":{"errors":1,"messages":[{"message":"In a trait.","line":2}]}
},"errors":["Ignored error pattern #x# was not matched."]}"#;
    let all = parse_phpstan_output(out);
    let mine = findings_for_file(all.clone(), "src/Service/Mailer.php");
    assert_eq!(mine.len(), 2);
    assert_eq!(findings_for_file(all, "src/Service/Sends.php").len(), 1);

    let text = "<?php\n\nclass Mailer {\n\tpublic function send() {}  \n}\n";
    let diags = phpstan_diagnostics(&mine, text);
    assert_eq!(diags[0].source.as_deref(), Some("phpstan"));
    assert_eq!(
        diags[0].code,
        Some(NumberOrString::String("missingType.return".to_string()))
    );
    assert_eq!(diags[0].range.start.line, 3);
    assert_eq!(diags[0].range.start.character, 1);
    assert_eq!(diags[0].range.end.character, 26);
    // A line past the end of the buffer still yields a valid, empty range.
    assert_eq!(diags[1].code, None);
    assert_eq!(diags[1].range.start, diags[1].range.end);

    assert!(phpstan_diagnostics(&[] as &[AnalysisFinding], text).is_empty());
}

#[test]
fn phpstan_looks_only_at_project_php_sources() {
    let root = Path::new("/p");
    let target = |rel: &str| phpstan_target(root, &root.join(rel));
    assert_eq!(target("src/A.php").as_deref(), Some("src/A.php"));
    assert_eq!(target("vendor/x/A.php"), None);
    assert_eq!(target("var/cache/A.php"), None);
    assert_eq!(target("resources/views/a.blade.php"), None);
    assert_eq!(target("templates/a.html.twig"), None);
    assert_eq!(phpstan_target(root, Path::new("/elsewhere/A.php")), None);
}

fn send(stdin: &mut impl Write, payload: &Value) {
    let body = serde_json::to_string(payload).unwrap();
    write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    stdin.flush().unwrap();
}

fn receive(reader: &mut impl BufRead) -> Value {
    let mut length = 0;
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0, "server closed");
        let line = line.trim();
        if line.is_empty() {
            break;
        }
        if let Some(n) = line.strip_prefix("Content-Length:") {
            length = n.trim().parse().unwrap();
        }
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}

/// Reads until `wanted` accepts a message.
fn receive_until(reader: &mut impl BufRead, wanted: impl Fn(&Value) -> bool) -> Value {
    loop {
        let msg = receive(reader);
        if wanted(&msg) {
            return msg;
        }
    }
}

#[cfg(unix)]
#[test]
fn the_server_publishes_phpstan_findings_and_answers_will_rename_files() {
    use std::os::unix::fs::PermissionsExt;

    let dir = symfony_project();
    let root = dir.path();
    record_declined_setup(root).unwrap();
    write(root, "phpstan.neon", "parameters:\n    level: 5\n");
    // Stands in for PHPStan: reports one error on line 8 of the file it is given.
    let fake = write(
        root,
        "vendor/bin/phpstan",
        "#!/bin/sh\nfor last; do :; done\nprintf '{\"totals\":{\"errors\":0,\"file_errors\":1},\"files\":{\"%s/%s\":{\"errors\":1,\"messages\":[{\"message\":\"Fake finding.\",\"line\":8,\"identifier\":\"fake.rule\"}]}},\"errors\":[]}' \"$PWD\" \"$last\"\nexit 1\n",
    );
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_phppilot"))
        .arg("lsp")
        .env("PHPPILOT_EXEC", "host")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    send(
        &mut stdin,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "processId": null,
            "rootUri": Url::from_file_path(root).unwrap(),
            "capabilities": {}
        }}),
    );
    let init = receive_until(&mut stdout, |m| m["id"] == 1);
    let filters =
        &init["result"]["capabilities"]["workspace"]["fileOperations"]["willRename"]["filters"];
    assert_eq!(filters[0]["pattern"]["glob"], "**/*.php");
    assert_eq!(filters[2]["pattern"]["matches"], "folder");
    send(
        &mut stdin,
        &json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
    );

    let mailer = root.join("src/Service/Mailer.php");
    let mailer_uri = Url::from_file_path(&mailer).unwrap();
    send(
        &mut stdin,
        &json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
            "textDocument": {
                "uri": mailer_uri, "languageId": "php", "version": 1,
                "text": fs::read_to_string(&mailer).unwrap()
            }
        }}),
    );
    let published = receive_until(&mut stdout, |m| {
        m["method"] == "textDocument/publishDiagnostics"
            && m["params"]["diagnostics"]
                .as_array()
                .is_some_and(|d| !d.is_empty())
    });
    assert_eq!(published["params"]["uri"], json!(mailer_uri));
    let found = &published["params"]["diagnostics"][0];
    assert_eq!(found["source"], "phpstan");
    assert_eq!(found["code"], "fake.rule");
    assert_eq!(found["message"], "Fake finding.");
    assert_eq!(found["range"]["start"]["line"], 7);

    send(
        &mut stdin,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "workspace/willRenameFiles", "params": {
            "files": [{
                "oldUri": mailer_uri,
                "newUri": Url::from_file_path(root.join("src/Mail/Mailer.php")).unwrap()
            }]
        }}),
    );
    let renamed = receive_until(&mut stdout, |m| m["id"] == 2);
    let changes = renamed["result"]["changes"].as_object().unwrap();
    let own = changes[mailer_uri.as_str()].as_array().unwrap();
    assert!(own.iter().any(|e| e["newText"] == "App\\Mail"), "{own:?}");
    let home = Url::from_file_path(root.join("src/Controller/HomeController.php")).unwrap();
    assert!(
        changes[home.as_str()]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["newText"] == "App\\Mail\\Mailer")
    );

    // A file nobody refers to and that holds no class: nothing to change.
    send(
        &mut stdin,
        &json!({"jsonrpc": "2.0", "id": 3, "method": "workspace/willRenameFiles", "params": {
            "files": [{
                "oldUri": Url::from_file_path(root.join("config/web.php")).unwrap(),
                "newUri": Url::from_file_path(root.join("config/main.php")).unwrap()
            }]
        }}),
    );
    assert!(receive_until(&mut stdout, |m| m["id"] == 3)["result"].is_null());

    let _ = child.kill();
    let _ = child.wait();
}
