//! `config/voicechat_server.toml`, written with its defaults the first time the server starts. The
//! JSON of the legacy `.hnmod` is read once when the new file is not there yet, and its values carried
//! over. The SDK only lets a mod read config files named after its id, so the legacy
//! `config/voicechat-server.json` has to be renamed to `config/voicechat_server.json` first.
use mod_api::{ConfigFileError, ConfigPath, ServerHost};

use crate::relay::Config;

const FILE: &str = "voicechat_server.toml";
const LEGACY: &str = "voicechat_server.json";

/// The file as written: every key at its value, with what it does.
pub(crate) fn render(config: &Config) -> String {
    format!(
        "# Voice chat for players whose client speaks Simple Voice Chat 2.6.x's protocol. Players without\n\
         # one join and play as on any server. No port is opened until the first voice chat client asks.\n\
         \n\
         # false: no port, no answer to clients.\n\
         enabled = {}\n\
         # The UDP port voices use. A host that gives one port for the game usually forwards UDP on it too:\n\
         # use the game's port then.\n\
         port = {}\n\
         bind = {:?}\n\
         # Where clients send UDP, when not the game server's own address: a port, a host, or host:port.\n\
         voice_host = {:?}\n\
         # Blocks a voice carries, and a whisper.\n\
         distance = {:?}\n\
         whisper_distance = {:?}\n\
         # Players may make and join groups.\n\
         groups = {}\n\
         # A client silent 10 times this long shows as disconnected (100 to 60000; clients are told the value used).\n\
         keep_alive_ms = {}\n\
         mtu = {}\n",
        config.enabled,
        config.port,
        config.bind,
        config.voice_host,
        config.distance,
        config.whisper_distance,
        config.groups,
        config.keep_alive_ms,
        config.mtu,
    )
}

fn read(host: &dyn ServerHost, name: &str) -> Result<Option<Vec<u8>>, String> {
    let path = ConfigPath::new(name).map_err(|e| e.to_string())?;
    match host.config_files().read(&path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(ConfigFileError::NotFound) => Ok(None),
        Err(e) => Err(format!("{name}: {e}")),
    }
}

pub(crate) fn parse(source: &str) -> Result<Config, String> {
    let config: Config = toml::from_str(source).map_err(|e| e.to_string())?;
    for (key, value) in [
        ("distance", config.distance),
        ("whisper_distance", config.whisper_distance),
    ] {
        if !(value.is_finite() && value >= 0.0) {
            return Err(format!("{key}: a number of blocks, 0 or more"));
        }
    }
    Ok(config)
}

/// The configuration, writing the file at the first start. Err for a file that does not read.
pub(crate) fn load(host: &dyn ServerHost) -> Result<Config, String> {
    if let Some(bytes) = read(host, FILE)? {
        let text = std::str::from_utf8(&bytes).map_err(|e| format!("{FILE}: {e}"))?;
        return parse(text).map_err(|e| format!("{FILE}: {e}"));
    }
    // An absent legacy file means the defaults. One the host refuses to read is an error, so the
    // defaults are not written over settings that were never seen. One that is not valid JSON is
    // left alone and the defaults apply, as it always was.
    let config = read(host, LEGACY)?
        .and_then(|bytes| serde_json::from_slice::<Config>(&bytes).ok())
        .unwrap_or_default();
    let path = ConfigPath::new(FILE).map_err(|e| e.to_string())?;
    host.config_files()
        .write(&path, render(&config).as_bytes())
        .map_err(|e| format!("cannot write {FILE}: {e}"))?;
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_written_reads_back_as_the_same_settings() {
        let config = Config {
            enabled: false,
            port: 25565,
            bind: "127.0.0.1".into(),
            voice_host: "voice.example.org:24454".into(),
            distance: 64.5,
            whisper_distance: 8.0,
            groups: false,
            keep_alive_ms: 2500,
            mtu: 1200,
        };
        assert_eq!(parse(&render(&config)), Ok(config));
        assert_eq!(parse(&render(&Config::default())), Ok(Config::default()));
    }

    #[test]
    fn a_missing_key_keeps_its_default_and_a_bad_value_is_refused() {
        assert_eq!(
            parse("port = 25565").map(|c| (c.port, c.distance)),
            Ok((25565, 48.0))
        );
        assert!(parse("port = \"high\"").is_err());
        assert!(parse("distance = -1.0").is_err());
        assert!(parse("distance = nan").is_err());
    }
}
