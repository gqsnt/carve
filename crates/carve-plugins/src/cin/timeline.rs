//! The visual ghost is authoritative for display position and sub-tick
//! endpoints. CIN anchors recover the applied inputs and physical velocity.
use super::*;

pub(crate) struct Table {
    raw: Arc<[u8]>,
    anchors: Vec<usize>,
    skip: u32,
    physics: Physics,
    course: Course,
}
impl Table {
    pub fn build(map: &Map, raw: Arc<[u8]>, expected: Run) -> Result<Arc<Self>> {
        let mut r = Reader(&raw);
        let Header {
            manifest,
            course,
            run,
            applied,
            ..
        } = header(map, &mut r)?;
        ensure!(run == expected, "input stream belongs to a different run");
        let mut last = [0; 6];
        let mut anchors = Vec::with_capacity(applied.div_ceil(INTERVAL) as usize);
        for i in 0..applied {
            if i.is_multiple_of(INTERVAL) {
                last = [0; 6];
                anchors.push(raw.len() - r.0.len());
                r.anchor(map, i == 0)?;
            }
            decode(&mut r, &mut last)?;
        }
        ensure!(r.0.is_empty(), "trailing data");
        Ok(Arc::new(Self {
            raw,
            anchors,
            skip: applied - run.ticks,
            physics: manifest.physics,
            course,
        }))
    }
}

pub(crate) struct Cursor {
    data: Arc<Table>,
    state: Option<State>,
}
struct State {
    player: Player,
    io: MapState,
    next: u32,
    offset: usize,
    last: [u32; 6],
    event: carve_ext_abi::ExtTelemetry,
    buttons: u32,
}
impl Cursor {
    pub fn new(data: Arc<Table>) -> Box<Self> {
        Box::new(Self { data, state: None })
    }

    /// Random access costs at most 256 steps. Forward playback advances
    /// from the prior state within a block, including half-speed holds.
    pub fn sample(&mut self, map: &Map, tick: u32) -> Result<(carve_ext_abi::ExtTelemetry, u32)> {
        let t = &self.data;
        let wanted = t.skip.checked_add(tick).context("tick overflow")?.max(1);
        let block = (wanted - 1) / INTERVAL;
        let first = block * INTERVAL;
        if self
            .state
            .as_ref()
            .is_none_or(|s| s.next > wanted || s.next <= first)
        {
            let at = *t.anchors.get(block as usize).context("invalid seek")?;
            let mut r = Reader(&t.raw[at..]);
            let (player, io) = r.anchor(map, first == 0)?;
            self.state = Some(State {
                player,
                io,
                next: first,
                offset: t.raw.len() - r.0.len(),
                last: [0; 6],
                event: Default::default(),
                buttons: 0,
            });
        }
        let state = self.state.as_mut().context("missing anchor")?;
        let mut r = Reader(&t.raw[state.offset..]);
        while state.next < wanted {
            let input = decode(&mut r, &mut state.last)?;
            let before = state.player;
            let result = map.step_course(
                &t.physics,
                Some(&t.course),
                &mut state.player,
                &mut state.io,
                input,
            );
            ensure!(
                !result.died && !result.overflow,
                "invalid movement in capture"
            );
            state.next += 1;
            state.event = observe(
                state.next,
                t.physics,
                &state.player,
                &Movement {
                    before,
                    input,
                    result,
                },
            );
            state.buttons = input.buttons;
        }
        state.offset = t.raw.len() - r.0.len();
        Ok((state.event, state.buttons))
    }
}
