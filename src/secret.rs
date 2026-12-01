//! Secrets: HTTP token and the per session secret an agent proves its identity with.

use std::io::Read;

use sha2::{Digest, Sha256};

/// Prefix of a session secret, so it is recognisable (and never taken for a key).
pub const SESSION_PREFIX: &str = "defib_";

/// 32 random bytes from the kernel, as 64 hex characters.
pub fn random_hex() -> Result<String, String>
{
	let mut bytes = [0u8; 32];
	std::fs::File::open("/dev/urandom")
		.and_then(|mut random| random.read_exact(&mut bytes))
		.map_err(|err| format!("génération d'un secret impossible : {}", err))?;
	return Ok(bytes.iter().map(|byte| format!("{:02x}", byte)).collect());
}

/// New session secret: returned once to the agent, only its hash is stored.
pub fn session_new() -> Result<String, String>
{
	return Ok(format!("{}{}", SESSION_PREFIX, random_hex()?));
}

/// SHA-256 of a secret, as stored in the configuration.
pub fn hash_get(secret: &str) -> String
{
	return Sha256::digest(secret.as_bytes())
		.iter()
		.map(|byte| format!("{:02x}", byte))
		.collect();
}

/// Constant time comparison, for secrets.
pub fn eq(given: &str, expected: &str) -> bool
{
	let (given, expected) = (given.as_bytes(), expected.as_bytes());
	if given.len() != expected.len()
	{
		return false;
	}
	return given
		.iter()
		.zip(expected)
		.fold(0u8, |diff, (a, b)| diff | (a ^ b))
		== 0;
}

#[cfg(test)]
mod tests
{
	use super::*;

	#[test]
	fn eq_compares_whole_value()
	{
		assert!(eq("abcd", "abcd"));
		assert!(!eq("abce", "abcd"));
		assert!(!eq("abc", "abcd"));
		assert!(!eq("", "abcd"));
	}

	#[test]
	fn session_secrets_are_distinct_and_hashed()
	{
		let first = session_new().expect("secret");
		let second = session_new().expect("secret");
		assert!(first.starts_with(SESSION_PREFIX) && first.len() == SESSION_PREFIX.len() + 64);
		assert_ne!(first, second);
		assert_eq!(hash_get(&first).len(), 64);
		assert_ne!(hash_get(&first), first);
	}
}
