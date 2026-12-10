//! Where `jot`'s files are: the first of an ordered list of [`Candidate`]s
//! the environment sets.
//!
//! This module holds the rules, not the list: the composition root builds
//! the list (the brief store is `$JOT_DIR`, else `$CLAUDE_CONFIG_DIR/jot`,
//! else `$HOME/.claude/jot`) and hands [`resolve`] an [`Env`] over the
//! process environment. [`Found::from`] says which candidate won, so the
//! choice can be explained.

use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

/// Environment variables, as the caller reads them.
pub trait Env {
    /// The value of variable `name`, or `None` when it is not set.
    fn var(&self, name: &str) -> Option<OsString>;
}

/// One place a path may come from: the value of environment variable
/// `var`, with `join` appended when it is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    /// The environment variable.
    pub var: &'static str,
    /// A relative path appended to its value, if any.
    pub join: Option<&'static str>,
}

impl Candidate {
    /// The value of `var` as it is.
    #[must_use]
    pub const fn var(var: &'static str) -> Self {
        Self { var, join: None }
    }

    /// The value of `var` with `join` appended.
    #[must_use]
    pub const fn joined(var: &'static str, join: &'static str) -> Self {
        Self {
            var,
            join: Some(join),
        }
    }
}

/// `$VAR` or `$VAR/join`.
impl fmt::Display for Candidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "${}", self.var)?;
        match self.join {
            Some(join) => write!(f, "/{join}"),
            None => Ok(()),
        }
    }
}

/// The path [`resolve`] picked, and the candidate it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The path.
    pub path: PathBuf,
    /// The candidate that produced it.
    pub from: Candidate,
}

/// No candidate's variable was set; lists what was tried, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotFound {
    /// The candidates, in the order they were tried.
    pub tried: Vec<Candidate>,
}

impl fmt::Display for NotFound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("none of ")?;
        for (index, candidate) in self.tried.iter().enumerate() {
            if index > 0 {
                f.write_str(", ")?;
            }
            write!(f, "`{candidate}`")?;
        }
        f.write_str(" is set")
    }
}

impl Error for NotFound {}

/// The first candidate whose variable `env` sets to a non-empty value, with
/// its `join` appended. Variables after it are not read.
///
/// # Errors
///
/// [`NotFound`] when every variable is unset or empty.
pub fn resolve(env: &impl Env, candidates: &[Candidate]) -> Result<Found, NotFound> {
    candidates
        .iter()
        .find_map(|candidate| {
            let value = env.var(candidate.var).filter(|value| !value.is_empty())?;
            let base = PathBuf::from(value);
            Some(Found {
                path: candidate
                    .join
                    .map_or_else(|| base.clone(), |join| base.join(join)),
                from: *candidate,
            })
        })
        .ok_or_else(|| NotFound {
            tried: candidates.to_vec(),
        })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use super::*;

    const FIRST: &str = "FIRST_DIR";
    const SECOND: &str = "SECOND_DIR";
    const FIRST_VALUE: &str = "/first";
    const SECOND_VALUE: &str = "/second";
    const JOIN: &str = "sub/folder";

    const CANDIDATES: &[Candidate] = &[Candidate::var(FIRST), Candidate::joined(SECOND, JOIN)];

    /// An environment from a map, recording which variables were read.
    #[derive(Default)]
    struct MapEnv {
        vars: BTreeMap<&'static str, &'static str>,
        read: RefCell<Vec<String>>,
    }

    impl MapEnv {
        fn with(vars: &[(&'static str, &'static str)]) -> Self {
            Self {
                vars: vars.iter().copied().collect(),
                ..Self::default()
            }
        }
    }

    impl Env for MapEnv {
        fn var(&self, name: &str) -> Option<OsString> {
            self.read.borrow_mut().push(name.to_owned());
            self.vars.get(name).map(OsString::from)
        }
    }

    #[test]
    fn the_first_set_candidate_wins_and_later_ones_are_not_read() {
        let env = MapEnv::with(&[(FIRST, FIRST_VALUE), (SECOND, SECOND_VALUE)]);
        assert_eq!(
            resolve(&env, CANDIDATES),
            Ok(Found {
                path: PathBuf::from(FIRST_VALUE),
                from: Candidate::var(FIRST),
            })
        );
        assert_eq!(*env.read.borrow(), [FIRST]);
    }

    #[test]
    fn a_later_candidate_appends_its_join() {
        let env = MapEnv::with(&[(SECOND, SECOND_VALUE)]);
        assert_eq!(
            resolve(&env, CANDIDATES),
            Ok(Found {
                path: PathBuf::from("/second/sub/folder"),
                from: Candidate::joined(SECOND, JOIN),
            })
        );
    }

    #[test]
    fn an_empty_value_counts_as_unset() {
        let env = MapEnv::with(&[(FIRST, ""), (SECOND, SECOND_VALUE)]);
        assert_eq!(
            resolve(&env, CANDIDATES).map(|found| found.from),
            Ok(Candidate::joined(SECOND, JOIN))
        );
    }

    #[test]
    fn nothing_set_lists_what_was_tried() {
        let err = resolve(&MapEnv::with(&[(FIRST, "")]), CANDIDATES).unwrap_err();
        assert_eq!(
            err,
            NotFound {
                tried: CANDIDATES.to_vec()
            }
        );
        assert_eq!(
            err.to_string(),
            "none of `$FIRST_DIR`, `$SECOND_DIR/sub/folder` is set"
        );
    }
}
