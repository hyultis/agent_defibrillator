#![allow(clippy::needless_return)]

//! Records the git state of the build (tag, commit) for `version`.

use std::process::Command;

fn git(args: &[&str]) -> Option<String>
{
	let output = Command::new("git").args(args).output().ok()?;
	if !output.status.success()
	{
		return None;
	}
	let text = String::from_utf8(output.stdout).ok()?.trim().to_string();
	return (!text.is_empty()).then_some(text);
}

fn main()
{
	for path in [".git/HEAD", ".git/index", ".git/refs", ".git/packed-refs", "src"]
	{
		println!("cargo:rerun-if-changed={}", path);
	}
	// outside a git checkout (crates.io package…): nothing recorded
	let describe = git(&["describe", "--tags", "--always", "--dirty"]).unwrap_or_default();
	let commit = git(&["rev-parse", "HEAD"]).unwrap_or_default();
	let tag = git(&["describe", "--tags", "--exact-match", "HEAD"]).unwrap_or_default();
	println!("cargo:rustc-env=DEFIB_GIT_DESCRIBE={}", describe);
	println!("cargo:rustc-env=DEFIB_GIT_COMMIT={}", commit);
	println!("cargo:rustc-env=DEFIB_GIT_TAG={}", tag);
}
