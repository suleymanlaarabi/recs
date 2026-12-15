use zed::settings::LspSettings;
use zed_extension_api as zed;

struct Recs;

impl zed::Extension for Recs {
    fn new() -> Self {
        Self
    }

    fn language_server_command(
        &mut self,
        server: &zed::LanguageServerId,
        worktree: &zed::Worktree,
    ) -> zed::Result<zed::Command> {
        let binary = LspSettings::for_worktree(server.as_ref(), worktree)
            .ok()
            .and_then(|settings| settings.binary);
        // Order: user setting, the binary installed by `make install-zed`, PATH.
        let command = binary
            .as_ref()
            .and_then(|binary| binary.path.clone())
            .or_else(|| option_env!("RECS_ZED_SERVER").map(str::to_owned))
            .or_else(|| worktree.which("recs-lsp"))
            .ok_or("Install recs-lsp on PATH or set lsp.recs-lsp.binary.path in Zed.")?;

        Ok(zed::Command {
            command,
            args: binary
                .and_then(|binary| binary.arguments)
                .unwrap_or_default(),
            env: worktree.shell_env(),
        })
    }
}

zed::register_extension!(Recs);
