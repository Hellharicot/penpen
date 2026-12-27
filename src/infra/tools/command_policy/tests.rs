use super::parse::Stream;
use super::policy::{CommandPolicy, Plan};
use crate::domain::config::settings::HarnessSettings;

use std::fs;
use std::path::PathBuf;

/// `<tmp>/project`, next to a `secret` file it must not reach.
struct Project {
    dir: PathBuf,
    policy: CommandPolicy,
}

impl Project {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("penpen-policy-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let root = dir.join("project");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(dir.join("secret"), "secret").unwrap();
        for file in [
            "a.txt",
            "b.txt",
            "-delete",
            "src/main.rs",
            "src/lib.rs",
            "run.sh",
        ] {
            fs::write(root.join(file), "text").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("secret"), root.join("link")).unwrap();
        let settings = HarnessSettings {
            read_commands: vec!["jq".into()],
            test_commands: vec![
                "cargo test".into(),
                "cargo clippy".into(),
                "./run.sh".into(),
            ],
            ..Default::default()
        };
        let policy = CommandPolicy::new(&settings, &root).unwrap();
        Self { dir, policy }
    }

    fn argv(&self, line: &str) -> Vec<String> {
        let mut plan = self.plan(line);
        plan.pipelines.remove(0).commands.remove(0).argv
    }

    fn plan(&self, line: &str) -> Plan {
        self.policy
            .check(line)
            .unwrap_or_else(|reason| panic!("{line:?} refused: {reason}"))
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn reading_runs_freely() {
    let project = Project::new("read");
    for line in [
        "ls -la",
        "cat src/main.rs a.txt",
        "cat src/../a.txt",
        "head -n 10 a.txt && tail -5 b.txt",
        "rg foo | sort -u | head",
        "rg -n --glob '*.rs' 'fn \\w+\\(' src",
        "rg \"/api/users\"",
        "rg 'a|b' ; rg \"end$\"",
        "grep -rn --include=*.rs foo src",
        "find . -name '*.rs' -not -path './target/*' -mtime -5",
        "find . \\( -name a -o -name b \\) -print",
        "sort -t, -k2,2n a.txt | uniq -c",
        "git status --short",
        "git --no-pager log --oneline -5",
        "git log -n 3 --format=%h -- src",
        "git diff HEAD~1 --stat",
        "git show HEAD:src/main.rs",
        "git blame -L 1,5 src/main.rs",
        "git ls-tree -r --name-only HEAD",
        "git branch",
        "git branch -a --list",
        "which cargo",
        "ls nothing 2>/dev/null || echo none",
        "ls 2>&1 > /dev/null",
        "ls &> /dev/null;",
        "cd src && cat main.rs",
        "sed -n '1,5p' src/main.rs",
        "sed -n '1,5p;10,$p' src/main.rs",
        "nl -ba src/main.rs | sed -n '1,5p'",
        "sed -n -e '1,5p' -e '8p' src/main.rs",
        "echo \"=== a > b ===\"",
        "echo '$(rm x)' \\$HOME",
        "test -f a.txt && echo yes",
        "jq . /etc/hosts",
        "! grep -rn foo src",
        "ls && ! rg foo | head",
    ] {
        assert!(!project.plan(line).has_oracle(), "{line}");
    }
}

#[test]
fn the_users_test_commands_take_any_argument() {
    let project = Project::new("oracle");
    for line in [
        "cargo test",
        "cargo test --lib -- --nocapture",
        "cargo test 2>&1 | tail -50",
        "cargo clippy && echo --- && cargo test",
        "cd src && cargo test",
        "./run.sh fast",
        "cargo test 2>&1 | tail -5 && ! grep -rniE 'a|\\[B' src",
    ] {
        assert!(project.plan(line).has_oracle(), "{line}");
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "test scenario kept intact for readability"
)]
fn anything_else_is_refused() {
    let project = Project::new("refused");
    for line in [
        "",
        "rm -rf x",
        "ls && rm -rf x",
        "ls\nrm -rf x",
        "ls & rm x",
        "ls |& rm x",
        "ls | | wc",
        "ls &&",
        "echo $(rm x)",
        "echo \"$(rm x)\"",
        "echo `rm x`",
        "echo \"`rm x`\"",
        "echo $HOME",
        "echo $'x'",
        "echo \"$HOME\"",
        "cargo test; echo \"exit: $?\"",
        "cat <(rm x)",
        "(rm x)",
        "echo 'open",
        "echo hi > out.txt",
        "echo hi >out.txt",
        "echo hi >> out.txt",
        "echo hi >| out.txt",
        "echo hi &> out.txt",
        "echo hi >& out.txt",
        "echo hi > /dev/null/../../out.txt",
        "cargo test > out.txt",
        "ls | tee out.txt",
        "find . | xargs rm",
        "env rm x",
        "sh -c 'rm x'",
        "PAGER=rm git log",
        "/tmp/ls",
        "./ls",
        "src/run.sh",
        "cd src && ./run.sh",
        "! cargo test",
        "! cargo test | tail",
        "!",
        "! ",
        "! ! ls",
        "!ls",
        "ls | ! wc",
        "! rm x",
        "! cd src && ls",
        "cargo publish",
        "cargo testing",
        "cargo",
        "make",
        "tree -o out.txt",
        // Options that write or run something.
        "find . -delete",
        "find . -exec rm {} +",
        "find . -execdir rm {} +",
        "find . -ok rm {} +",
        "find . -fprint out.txt",
        "find -L .",
        "rg --pre rm foo",
        "rg --pre=rm foo",
        "rg -e -- --pre=rm foo",
        "rg --hostname-bin=rm foo",
        "rg -nL foo",
        "grep -R foo .",
        "sort -o out.txt a.txt",
        "sort -uo out.txt a.txt",
        "sort --outp=out.txt a.txt",
        "sort --compress-program=rm a.txt",
        "uniq a.txt out.txt",
        "git",
        "git push --force",
        "git reset --hard HEAD~3",
        "git clean -fdx",
        "git checkout .",
        "git branch -D main",
        "git branch new",
        "git branch -a new",
        "git branch -f main HEAD~1",
        "git grep -Orm foo",
        "git -c core.pager=rm log",
        "git -C .. log",
        "git diff --output=out.txt",
        "git diff --outp=out.txt",
        "git log --ext-diff",
        "git status -v",
        "git status -sbv",
        "git status --verbose",
        // Outside the project.
        "cat ../secret",
        "cat src/../../secret",
        "cat ~/.ssh/id_rsa",
        "ls /",
        "grep -f../secret a.txt",
        "grep -nf../secret a.txt",
        "grep --file=../secret a.txt",
        "git diff --no-index a.txt ../secret",
        "cd .. && ls",
        "cd src; ls",
        "cd src || ls",
        "cd src",
        "ls && cd src && ls",
    ] {
        let result = project.policy.check(line);
        assert!(result.is_err(), "{line:?} accepted: {result:?}");
    }
    #[cfg(unix)]
    for line in [
        "cat /etc/passwd",
        "cat /etc/pass*",
        "cat link",
        "cat lin*",
        "grep -flink a.txt",
    ] {
        assert!(project.policy.check(line).is_err(), "{line:?} accepted");
    }
}

#[test]
fn arguments_are_what_a_shell_would_pass() {
    let project = Project::new("argv");
    for (line, expected) in [
        (r#"echo a"b c"'d e'\ f"#, vec!["echo", "ab cd e f"]),
        (r#"echo "" "\"\$\n""#, vec!["echo", "", "\"$\\n"]),
        ("ls *.txt", vec!["ls", "a.txt", "b.txt"]),
        ("ls '*.txt' no*pe", vec!["ls", "*.txt", "no*pe"]),
        ("ls s?c/[l-m]*.rs", vec!["ls", "src/lib.rs", "src/main.rs"]),
        ("ls [!ab]*.sh", vec!["ls", "run.sh"]),
        ("ls *delete", vec!["ls", "./-delete"]),
    ] {
        assert_eq!(project.argv(line), expected, "{line}");
    }
}

#[test]
fn dotfiles_are_not_read_without_asking() {
    let project = Project::new("dotfiles");
    let root = project.dir.join("project");
    for folder in [".git", ".config/app", "src/.cache"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    for file in [".env", ".config/app/keys", "src/.cache/data"] {
        fs::write(root.join(file), "secret").unwrap();
    }
    for line in [
        "cat .env",
        "cat ./.env",
        "cat src/../.env",
        "cat .e*",
        "head -n1 .config/app/keys",
        "wc --files0-from=.env",
        "grep -f.env a.txt",
        "grep secret .env",
        "rg secret src/.cache",
        "jq . .env",
        "cd .config && cat app/keys",
        "git show HEAD:.env",
        "git show HEAD:./src/.cache/data",
        "git diff -- .env",
        "git blame .deleted",
        "cargo test && cat .env",
    ] {
        let reason = project.policy.check(line).expect_err(line);
        assert!(reason.contains("dotfile"), "{line}: {reason}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join(".env"), root.join("plain")).unwrap();
        assert!(project.policy.check("cat plain").is_err());
    }
    for line in [
        "cat a.txt",
        "ls -la",
        "ls .config",
        "find . -name .env",
        "test -f .env",
        "grep -r fn . --exclude-dir=.git",
        "rg fn .",
        "git log ..main",
    ] {
        project.plan(line);
    }
    let settings = HarnessSettings::default();
    // A project that is in a dotfolder reads as any other.
    let inner = CommandPolicy::new(&settings, &root.join(".config/app")).unwrap();
    assert!(inner.check("cat keys").is_ok());
    let checks = CommandPolicy::new(&settings, &root)
        .unwrap()
        .with_dotfiles();
    assert!(checks.check("grep secret .env").is_ok());
}

#[test]
fn redirections_apply_in_order() {
    let project = Project::new("streams");
    for (line, stdout, stderr) in [
        ("ls 2>&1", Stream::Out, Stream::Out),
        ("ls >/dev/null 2>&1", Stream::Null, Stream::Null),
        ("ls 2>&1 >/dev/null", Stream::Null, Stream::Out),
        ("echo 2 >&2", Stream::Err, Stream::Err),
    ] {
        let plan = project.plan(line);
        let step = &plan.pipelines[0].commands[0];
        assert_eq!((step.stdout, step.stderr), (stdout, stderr), "{line}");
    }
}

#[test]
fn a_config_entry_is_the_start_of_one_command() {
    for entry in [
        "",
        "cargo test && rm x",
        "cargo test > out",
        "ls | wc",
        "! cargo test",
    ] {
        let settings = HarnessSettings {
            test_commands: vec![entry.into()],
            ..Default::default()
        };
        let reason = CommandPolicy::new(&settings, &std::env::temp_dir())
            .err()
            .unwrap_or_else(|| panic!("{entry:?} accepted"));
        assert!(reason.contains("test_commands"), "{reason}");
    }
}

#[test]
fn read_commands_find_penpen_and_error_hints() {
    let project = Project::new("new_reads");
    let root = project.dir.join("project");
    fs::create_dir_all(root.join(".penpen/harness")).unwrap();
    fs::write(root.join(".penpen/harness/backlog.yaml"), "").unwrap();
    fs::write(root.join(".env"), "SECRET=1").unwrap();
    fs::write(root.join("a.txt"), "hello").unwrap();

    for line in [
        "nl -ba a.txt",
        "stat a.txt",
        "file -b --mime-type a.txt",
        "git grep -n hello",
        "git tag",
        "git tag -l",
        "git tag -l 'v*'",
        "git tag --contains HEAD",
        "git rev-list --count HEAD",
        "git diff-tree --no-commit-id --name-only -r HEAD",
        "find . -path './.penpen' -prune",
        "find . -not -path './.penpen/*' -type f",
    ] {
        project.plan(line);
    }

    for (line, expected) in [
        ("file -C a.txt", "not an allowed option"),
        ("file -m a.txt a.txt", "not an allowed option"),
        ("file -L a.txt", "not an allowed option"),
        ("git tag v1.0", "only lists tags"),
        ("git tag --format -l v1", "only lists tags"),
        ("git tag -d v1.0", "not an allowed option"),
        ("git branch new", "only lists branches"),
        ("grep -R foo .", "use `-r` instead of `-R`"),
        ("grep -e -- -R .", "use `-r` instead of `-R`"),
        (
            "sed -i 's/a/b/' a.txt",
            "Only read-only line-range `sed -n 'START,ENDp' <file>`",
        ),
        (
            "sed '1,5p' a.txt",
            "Only read-only line-range `sed -n 'START,ENDp' <file>`",
        ),
        (
            "sed -n '1e id' a.txt",
            "Only read-only line-range `sed -n 'START,ENDp' <file>`",
        ),
        (
            "sed -n '1w out' a.txt",
            "Only read-only line-range `sed -n 'START,ENDp' <file>`",
        ),
        (
            "sed -n '1r /etc/passwd' a.txt",
            "Only read-only line-range `sed -n 'START,ENDp' <file>`",
        ),
        (
            "sed -n 's/a/b/p' a.txt",
            "Only read-only line-range `sed -n 'START,ENDp' <file>`",
        ),
        (
            "sed -n '1,5p' -f bad.sed a.txt",
            "`-f` is not an allowed option of `sed`",
        ),
        ("sed -n '1,5p' /etc/passwd", "outside the project"),
        ("sed -n '1,5p' .env", "is a dotfile"),
        ("head: -n 5 a.txt", "Remove the trailing `:` to run `head`"),
        ("python3 -c 'print(1)'", "not allowed here"),
        ("find . -exec rm {} +", "runs commands"),
        ("find .penpen -type f", "belongs to PenPen"),
    ] {
        let reason = project.policy.check(line).expect_err(line);
        assert!(reason.contains(expected), "{line}: {reason}");
    }

    let settings = HarnessSettings {
        read_dotfiles: true,
        ..Default::default()
    };
    let policy = CommandPolicy::new(&settings, &root).unwrap();
    assert!(policy.check("cat .env").is_ok());
    assert!(policy.check("cat .penpen/harness/backlog.yaml").is_err());
    assert!(
        policy
            .check("git show HEAD~1:.penpen/harness/state.yaml")
            .is_err()
    );
}
