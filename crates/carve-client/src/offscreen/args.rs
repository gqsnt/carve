//! Only the qualification harness understands capture arguments.
use crate::{
    interface::ClientModal,
    options::{Options, Page},
};
use anyhow::{Context, Result, bail, ensure};
use std::{ffi::OsStr, path::PathBuf};

pub(crate) const USAGE: &str = "  --render FILE.png  render one offscreen view, no window
  --camera 'X Y Z PITCH YAW'  override the offscreen eye
  --settle SECONDS   advance the local simulation before capture, default 0.75
  --panel NAME       play, chat, menu, console, scores, home, maps, favorites, connect, ranks, practice, settings or binds
  --benchmark N      time N offscreen frames after a warmup
  --freeze-reference FILE   freeze fully textured pixels for a local benchmark
  --reference FILE   qualify the first matching textured frame in a benchmark
  --drive            hold forward and jump during an offscreen run
  --jump-after SEC   jump after this much ground time in --drive, default 0.32";

#[derive(Clone, Debug)]
pub(crate) struct Capture {
    pub render: Option<PathBuf>,
    pub camera: Option<[f32; 5]>,
    pub settle: f32,
    pub panel: ClientModal,
    pub scores: bool,
    pub benchmark: usize,
    pub(crate) reference: Option<(PathBuf, bool)>,
    pub drive: bool,
    pub jump_after: f32,
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            render: None,
            camera: None,
            settle: 0.75,
            panel: ClientModal::Play,
            scores: false,
            benchmark: 0,
            reference: None,
            drive: false,
            jump_after: 0.32,
        }
    }
}

impl Capture {
    pub(crate) fn parse(&mut self, flag: &str, value: &OsStr, page: &mut Page) -> Result<bool> {
        let text = || value.to_str().context("expected text");
        match flag {
            "--render" => self.render = Some(value.into()),
            "--settle" => self.settle = text()?.parse()?,
            "--jump-after" => {
                self.drive = true;
                self.jump_after = text()?.parse()?;
                ensure!(
                    (0. ..=120.).contains(&self.jump_after),
                    "jump delay outside range"
                );
            }
            "--freeze-reference" | "--reference" => {
                ensure!(
                    self.reference.is_none(),
                    "one benchmark reference per invocation"
                );
                self.reference = Some((value.into(), flag == "--freeze-reference"));
            }
            "--benchmark" => {
                self.benchmark = text()?.parse()?;
                ensure!((1..=1_000_000).contains(&self.benchmark), "frame count");
            }
            "--panel" => {
                let name = text()?;
                self.scores = name == "scores";
                self.panel = match name {
                    "scores" => ClientModal::Play,
                    "play" => ClientModal::Play,
                    "menu" => ClientModal::Lobby,
                    "chat" => ClientModal::Chat,
                    "console" => ClientModal::Console,
                    name => {
                        *page = match name {
                            "home" => Page::Home,
                            "ranks" => Page::Ranks,
                            "practice" => Page::Practice,
                            "maps" => Page::Maps,
                            "favorites" => Page::Favorites,
                            "connect" => Page::Connect,
                            "settings" => Page::Settings,
                            "binds" => Page::Binds,
                            _ => bail!("unknown panel {name}"),
                        };
                        ClientModal::Play
                    }
                }
            }
            "--camera" => {
                let v = text()?
                    .split_ascii_whitespace()
                    .map(str::parse)
                    .collect::<Result<Vec<f32>, _>>()?;
                ensure!(
                    v.len() == 5 && v.iter().all(|v| v.abs() <= 1e7) && v[3].abs() <= 90.,
                    "camera is 'x y z pitch yaw'"
                );
                self.camera = Some([v[0], v[1], v[2], v[3], v[4]]);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub(crate) fn validate(&self, o: &Options) -> Result<()> {
        ensure!(
            (o.frames == 0 || !o.offscreen()) && (0. ..=120.).contains(&self.settle),
            "capture settings outside range"
        );
        if let Some((file, freeze)) = &self.reference {
            ensure!(
                self.benchmark > 0
                    && o.connect.is_none()
                    && !o.shaded
                    && !o.no_game
                    && o.page == Page::Home
                    && self.panel == ClientModal::Play,
                "texture verification requires a local textured --benchmark in play view"
            );
            ensure!(
                *freeze != file.try_exists()?,
                "require a new freeze file or an existing --reference"
            );
        }
        ensure!(
            self.render
                .as_ref()
                .is_none_or(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("png"))),
            "use a .png output file"
        );
        ensure!(
            o.offscreen()
                || (!self.drive
                    && !self.scores
                    && self.camera.is_none()
                    && self.panel == ClientModal::Play),
            "camera, drive and panel require --render or --benchmark"
        );
        ensure!(
            o.page != Page::Connect || o.in_lobby(),
            "lobby panels cannot open a map"
        );
        ensure!(
            !o.in_lobby()
                || (self.camera.is_none() && !self.drive && !self.scores && self.benchmark == 0),
            "a gameplay capture needs a map or server"
        );
        Ok(())
    }
}
