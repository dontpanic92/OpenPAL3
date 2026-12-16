#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemUiMode {
    StartMenu,
    InGame,
    MainMenu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemUiAction {
    None,
    StartNewGame,
    PlayMovie(u32),
    SaveGame(usize),
    LoadGame(usize),
    ReturnToTitle,
    ExitApp,
}
