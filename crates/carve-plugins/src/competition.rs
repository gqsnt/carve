//! A runner pins the actual world policy and layout together at spawn.
//! Neither a stored proof nor a later zone edit can choose its own rules.
use super::*;
use carve_db::{AccountId, ContentIdentity, Hash, Retention, SimVersion, Submission};
use carve_sim::Style;

#[derive(Clone)]
pub enum Competition {
    Practice,
    Ranked(Arc<CertifiedRules>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetworkCompetition {
    Practice,
    Ranked,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdentityScope {
    Local,
    Signed,
}

impl IdentityScope {
    pub fn allows(self, id: AccountId) -> bool {
        match self {
            // Negative even IDs belong exclusively to offline fixture runners.
            Self::Local => id.local_runner(),
            Self::Signed => id.signed(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WrVerification {
    Local,
    Verify,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProofPolicy {
    pub require_cin: bool,
    pub require_ghost: bool,
    pub wr: WrVerification,
}

impl ProofPolicy {
    pub fn retention(self) -> Retention {
        Retention {
            require_cin: self.require_cin,
            require_revision: self.require_cin,
            require_cgh: self.require_ghost,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExpectedCourse {
    pub course_sha256: Hash,
    pub rules_sha256: Hash,
}

/// Complete network settings resolved by the server before admission.
/// A certified layout pins these together for the entire attempt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RankedPolicy {
    pub styles: Arc<[Style]>,
    pub proof: ProofPolicy,
    pub max_ticks: u32,
}
impl RankedPolicy {
    pub fn standard(replays: bool) -> Self {
        Self {
            styles: NETWORK_STYLES.into(),
            proof: ProofPolicy::standard(true, replays),
            max_ticks: carve_db::MAX_RANKED_TICKS,
        }
    }
    pub fn validate(&self, replays: bool) -> Result<()> {
        ensure!(
            self.proof.require_cin && self.proof.wr == WrVerification::Verify,
            "ranked proof requires CIN and WR verification"
        );
        ensure!(
            !self.proof.require_ghost || replays,
            "ranked ghost policy requires replays"
        );
        ensure!(
            !self.styles.is_empty()
                && self
                    .styles
                    .iter()
                    .enumerate()
                    .all(|(i, s)| NETWORK_STYLES.contains(s) && !self.styles[..i].contains(s)),
            "empty, duplicate or unsupported ranked style"
        );
        ensure!(
            (1..=carve_db::MAX_RANKED_TICKS).contains(&self.max_ticks),
            "invalid ranked tick limit"
        );
        Ok(())
    }
}

pub struct CertifiedRules {
    pub(crate) mode: Mode,
    pub(crate) physics: Physics,
    pub(crate) sim_version: SimVersion,
    pub(crate) content: ContentIdentity,
    courses: Arc<Courses>,
    course_sha256: Hash,
    pub(crate) identity: IdentityScope,
    pub(crate) proof: ProofPolicy,
    allowed_styles: Arc<[Style]>,
    pub(crate) max_ticks: u32,
}

impl CertifiedRules {
    fn new(world: &Shared, identity: IdentityScope) -> Self {
        Self::for_layout(
            world.setup.mode,
            world.cfg,
            world.content,
            world.courses.clone(),
            world.setup.features.replays,
            identity,
        )
    }
    pub(super) fn for_layout(
        mode: Mode,
        physics: Physics,
        content: ContentIdentity,
        courses: Arc<Courses>,
        replays: bool,
        identity: IdentityScope,
    ) -> Self {
        let local = identity == IdentityScope::Local;
        Self {
            mode,
            physics,
            sim_version: physics.sim_version(),
            content,
            course_sha256: courses.layout_digest(),
            courses,
            identity,
            proof: ProofPolicy::standard(!local, replays),
            allowed_styles: if local {
                Style::ALL.into()
            } else {
                NETWORK_STYLES.into()
            },
            max_ticks: carve_db::MAX_RANKED_TICKS,
        }
    }
    fn local(world: &Shared) -> Self {
        Self::new(world, IdentityScope::Local)
    }
    fn signed(world: &Shared) -> Self {
        Self::new(world, IdentityScope::Signed)
    }
    pub fn policy(&self) -> RankedPolicy {
        RankedPolicy {
            styles: self.allowed_styles.clone(),
            proof: self.proof,
            max_ticks: self.max_ticks,
        }
    }
    pub fn identity(&self) -> IdentityScope {
        self.identity
    }
    pub fn proof(&self) -> ProofPolicy {
        self.proof
    }
    pub fn layout_digest(&self) -> Hash {
        self.course_sha256
    }
    pub fn allows_style(&self, style: Style) -> bool {
        self.allowed_styles.contains(&style)
    }

    pub fn expected(&self, board: Board) -> Result<ExpectedCourse> {
        ensure!(
            board.content == self.content
                && board.sim_version == self.sim_version
                && self.allows_style(board.style),
            "uncertified board"
        );
        let course = self
            .courses
            .track(board.track)
            .context("uncertified track")?;
        ensure!(
            board.stage == 0 || board.stage <= course.stages + 1,
            "uncertified stage"
        );
        Ok(ExpectedCourse {
            course_sha256: course.manifest.course,
            rules_sha256: course.board_rules(self.mode, board.stage, board.style),
        })
    }

    pub(super) fn submission(
        self: &Arc<Self>,
        map: Option<&replays::SharedMap>,
        run: Run,
        splits: &[Split],
        replay: Option<Vec<u8>>,
        inputs: Vec<u8>,
    ) -> Result<Submission> {
        ensure!(
            run.ticks <= self.max_ticks.min(carve_db::MAX_RANKED_TICKS),
            "ranked tick limit exceeded"
        );
        let expected = self.expected(run.board)?;
        ensure!(
            run.board.rules == expected.rules_sha256 && self.identity.allows(run.player),
            "uncertified attempt"
        );
        ensure!(
            !self.proof.require_ghost || replay.is_some(),
            "missing ghost"
        );
        let verifier: Option<carve_db::Verifier> = match self.proof.wr {
            WrVerification::Local => None,
            WrVerification::Verify => {
                let rules = self.clone();
                let arena = map.context("missing verification map")?.clone();
                Some(Arc::new(move |attempt| {
                    cin::verify_submission(arena.as_ref().as_ref(), &rules, expected, attempt)
                }))
            }
        };
        Ok(Submission {
            ticket: Default::default(),
            expected_course: expected.course_sha256,
            run,
            splits: Arc::from(splits),
            replay,
            inputs: Some(inputs),
            retention: self.proof.retention(),
            verifier,
        })
    }
}

impl Competition {
    pub fn ranked(&self) -> bool {
        matches!(self, Self::Ranked(_))
    }
    pub fn rules(&self) -> Option<&Arc<CertifiedRules>> {
        match self {
            Self::Practice => None,
            Self::Ranked(rules) => Some(rules),
        }
    }
    pub fn eligible(&self, id: PlayerId, style: Style) -> Option<&Arc<CertifiedRules>> {
        self.rules()
            .filter(|rules| rules.identity.allows(id) && rules.allows_style(style))
    }
}

impl Shared {
    pub(super) fn certify_local(&mut self) {
        if !self.scratch && self.setup.features.zones {
            self.competition = Competition::Ranked(Arc::new(CertifiedRules::local(self)));
        }
    }
    pub(super) fn replace_courses(&mut self, courses: Courses) {
        self.world_lines = Default::default();
        self.courses = Arc::new(courses);
        if let Competition::Ranked(old) = &self.competition {
            let mut rules = CertifiedRules::new(self, old.identity);
            rules.allowed_styles = old.allowed_styles.clone();
            rules.proof = old.proof;
            rules.max_ticks = old.max_ticks;
            self.competition = Competition::Ranked(Arc::new(rules));
        }
    }
}

impl Host {
    pub fn competition(&self) -> &Competition {
        &self.shared.competition
    }
    pub fn network_mode(&self) -> Option<NetworkCompetition> {
        self.shared.network
    }
    pub fn network(&mut self, mode: NetworkCompetition) -> Result<()> {
        self.configure_network(mode, None)
    }
    /// Validate first, then replace the complete policy in one operation.
    /// Binding an already configured world preserves all signed settings.
    pub fn configure_network(
        &mut self,
        mode: NetworkCompetition,
        policy: Option<RankedPolicy>,
    ) -> Result<()> {
        let next = match mode {
            NetworkCompetition::Practice => {
                ensure!(policy.is_none(), "ranked settings on practice world");
                Competition::Practice
            }
            NetworkCompetition::Ranked => {
                ensure!(
                    self.shared.setup.features.zones && !self.shared.scratch,
                    "ranked play requires timing zones and writable storage"
                );
                let replays = self.shared.setup.features.replays;
                let policy = policy
                    .or_else(|| {
                        self.competition()
                            .rules()
                            .filter(|r| r.identity == IdentityScope::Signed)
                            .map(|r| r.policy())
                    })
                    .unwrap_or_else(|| RankedPolicy::standard(replays));
                policy.validate(replays)?;
                let mut rules = CertifiedRules::signed(&self.shared);
                rules.allowed_styles = policy.styles;
                rules.proof = policy.proof;
                rules.max_ticks = policy.max_ticks;
                Competition::Ranked(Arc::new(rules))
            }
        };
        self.shared.network = Some(mode);
        self.shared.competition = next;
        Ok(())
    }
}

impl Runner {
    pub fn competition(&self) -> &Competition {
        &self.core.competition
    }
}

#[test]
fn account_classes_are_disjoint_at_the_competition_boundary() {
    for (id, local, signed) in [
        (AccountId::LOCAL, true, false),
        (AccountId::fixture("fixture"), true, false),
        (AccountId::guest(17), false, false),
        (AccountId(17), false, true),
        (AccountId(0), false, false),
    ] {
        assert_eq!(IdentityScope::Local.allows(id), local);
        assert_eq!(IdentityScope::Signed.allows(id), signed);
    }
}
