use crate::account::{Login, desktop_client};
use multiplayer_sdk::{Relay, Request, Result};
use std::{
    ffi::CString,
    sync::OnceLock,
    time::{Duration, Instant},
};
use steamworks::{
    Client,
    networking_types::{NetworkingAvailability, SendFlags},
    sys,
};

// The plugin process owns one Steam context. Both login modes share its global utilities.
fn utils() -> Result<*mut sys::ISteamNetworkingUtils> {
    let ptr = unsafe { sys::SteamAPI_SteamNetworkingUtils_SteamAPI_v004() };
    if ptr.is_null() {
        eprintln!("[steam.route] SteamNetworkingUtils unavailable");
        return Err("steam");
    }
    Ok(ptr)
}

pub(crate) async fn relays() -> Result<Vec<Relay>> {
    if std::env::var_os("FLSL_ANONYMOUS").is_some() {
        let login = Login::anonymous("").await?;
        measure(&login.callbacks)
    } else {
        measure(&desktop_client()?)
    }
}

fn measure(client: &Client) -> Result<Vec<Relay>> {
    let ptr = utils()?;
    let network = client.networking_utils();
    network.init_relay_network_access();
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut current = None;
    loop {
        crate::steam::poll(client);
        let status = network.detailed_relay_network_status();
        if matches!(status.availability(), Ok(NetworkingAvailability::Current)) {
            let since = current.get_or_insert_with(Instant::now);
            if since.elapsed() >= Duration::from_secs(1) {
                break;
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // The API writes at most the supplied array size. It can return a different
    // number of sites if its network configuration was just refreshed.
    let mut pops = [0; 512];
    let count = unsafe {
        sys::SteamAPI_ISteamNetworkingUtils_GetPOPList(ptr, pops.as_mut_ptr(), pops.len() as i32)
    };
    let mut relays = Vec::new();
    for &pop in pops.iter().take(count.max(0) as usize) {
        let id = pop_code(pop);
        if !valid_pop(&id) {
            continue;
        }
        let ping = unsafe { sys::SteamAPI_ISteamNetworkingUtils_GetDirectPingToPOP(ptr, pop) };
        relays.push(Relay {
            name: city(&id).into(),
            id,
            ping: u32::try_from(ping).ok(),
        });
    }
    relays.sort_by_key(|item| item.ping.unwrap_or(u32::MAX));
    if relays.is_empty() {
        let status = network.detailed_relay_network_status();
        eprintln!(
            "[steam.relay] GetPOPList={count} availability={:?} config={:?} relay={:?} debug={}",
            status.availability(),
            status.network_config(),
            status.any_relay(),
            status.debugging_message().replace(char::is_control, " ")
        );
        return Err("relayUnavailable");
    }
    Ok(relays)
}

fn pop_code(pop: u32) -> String {
    // SteamNetworkingTypes.h stores the fourth character above the airport code.
    let mut bytes = pop.to_be_bytes();
    bytes.rotate_left(1);
    bytes
        .into_iter()
        .filter(|&b| b != 0)
        .map(char::from)
        .collect()
}

fn valid_pop(id: &str) -> bool {
    (3..=4).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn city(id: &str) -> &str {
    match id {
        "hkg" | "hkg4" | "mhk1" => "Hong Kong",
        "tyo" | "nrt" | "mty1" => "Tokyo",
        "sgp" | "msg1" => "Singapore",
        "seo" | "icn" => "Seoul",
        "gum" => "Guam",
        "tpe" | "mtp1" => "Taipei",
        "ctu" | "ctut" | "ctuu" | "ctum" => "Chengdu",
        "pek" | "pekt" | "peku" | "pekm" => "Beijing",
        "sha" | "pvg" | "pvgt" | "pvgu" | "pvgm" => "Shanghai",
        "tgd" | "tgdt" | "tgdu" | "tgdm" => "Guangzhou",
        "bom" => "Mumbai",
        "maa" => "Chennai",
        "syd" | "msy1" => "Sydney",
        "sea" => "Seattle",
        "lax" | "mla1" => "Los Angeles",
        "iad" | "ash" | "mas1" => "Ashburn",
        "dfw" | "mdf1" => "Dallas",
        "ord" | "mch1" => "Chicago",
        "atl" | "mat1" => "Atlanta",
        "fra" | "dfra" | "mfr1" => "Frankfurt",
        "hel" => "Helsinki",
        "lon" | "lhr" | "dlhr" | "mln1" => "London",
        "ams" | "ams4" => "Amsterdam",
        "par" => "Paris",
        "mad" => "Madrid",
        "waw" => "Warsaw",
        "sto" | "dsto" => "Stockholm",
        "vie" | "dvie" => "Vienna",
        "dxb" | "mdb1" => "Dubai",
        "jnb" | "jhb" => "Johannesburg",
        "gru" | "sao" | "msp1" => "São Paulo",
        "lim" => "Lima",
        "scl" => "Santiago",
        "eze" => "Buenos Aires",
        _ => id,
    }
}

struct Policy {
    upload: u32,
    download: u32,
    coalesce: bool,
}
static POLICY: OnceLock<Policy> = OnceLock::new();

pub(crate) fn configure(request: &Request) -> Result<()> {
    use sys::ESteamNetworkingConfigValue as Key;
    let api = utils()?;
    let number = |key, value| {
        unsafe { sys::SteamAPI_ISteamNetworkingUtils_SetGlobalConfigValueInt32(api, key, value) }
            .then_some(())
            .ok_or_else(|| {
                eprintln!("[steam.route] SetGlobalConfigValueInt32 failed key={key:?}");
                "route"
            })
    };
    let text = |key, field| {
        let value = CString::new(request.value(field)?).map_err(|_| "config")?;
        // Steam copies the provided value during the call.
        unsafe {
            sys::SteamAPI_ISteamNetworkingUtils_SetGlobalConfigValueString(api, key, value.as_ptr())
        }
        .then_some(())
        .ok_or_else(|| {
            eprintln!("[steam.route] SetGlobalConfigValueString failed field={field}");
            "route"
        })
    };
    let seconds: i32 = request
        .value("timeout")?
        .parse()
        .ok()
        .filter(|s| (20..=120).contains(s))
        .ok_or("config")?;
    number(
        Key::k_ESteamNetworkingConfig_TimeoutConnected,
        seconds * 1000,
    )?;
    let location = request.value("relayCluster")?;
    if location != "auto" {
        if !valid_pop(location) {
            eprintln!("[steam.route] invalid relayCluster");
            return Err("route");
        }
        text(
            Key::k_ESteamNetworkingConfig_SDRClient_ForceRelayCluster,
            "relayCluster",
        )?;
    }
    POLICY
        .set(Policy {
            upload: request.value("upload")?.parse().map_err(|_| "config")?,
            download: request.value("download")?.parse().map_err(|_| "config")?,
            coalesce: request.value("coalesce")? == "true",
        })
        .map_err(|_| "config")?;
    let route = request.value("route")?;
    let mask = match route {
        "automatic" => return Ok(()),
        "relay" => sys::k_nSteamNetworkingConfig_P2P_Transport_ICE_Enable_Disable,
        "stun" => {
            text(Key::k_ESteamNetworkingConfig_P2P_STUN_ServerList, "stun")?;
            sys::k_nSteamNetworkingConfig_P2P_Transport_ICE_Enable_Private
                | sys::k_nSteamNetworkingConfig_P2P_Transport_ICE_Enable_Public
        }
        "turn" => {
            text(Key::k_ESteamNetworkingConfig_P2P_TURN_ServerList, "turn")?;
            text(Key::k_ESteamNetworkingConfig_P2P_TURN_UserList, "user")?;
            text(Key::k_ESteamNetworkingConfig_P2P_TURN_PassList, "password")?;
            sys::k_nSteamNetworkingConfig_P2P_Transport_ICE_Enable_Relay
        }
        _ => return Err("config"),
    };
    if route != "relay" {
        number(
            Key::k_ESteamNetworkingConfig_P2P_Transport_ICE_Implementation,
            1,
        )?;
        number(
            Key::k_ESteamNetworkingConfig_P2P_Transport_SDR_Penalty,
            10000,
        )?;
        number(Key::k_ESteamNetworkingConfig_TimeoutInitial, 60000)?;
    }
    number(Key::k_ESteamNetworkingConfig_P2P_Transport_ICE_Enable, mask)
}

pub(crate) fn flags(reliable: bool) -> SendFlags {
    let mode = if reliable {
        SendFlags::RELIABLE
    } else {
        SendFlags::UNRELIABLE
    };
    if POLICY.get().unwrap().coalesce {
        mode
    } else {
        mode | SendFlags::NO_NAGLE
    }
}

struct Pacer {
    rate: u32,
    next: Instant,
}
impl Pacer {
    fn new(kib: u32) -> Self {
        Self {
            rate: kib.saturating_mul(1024),
            next: Instant::now(),
        }
    }
    fn consume(&mut self, bytes: usize) {
        if self.rate > 0 {
            let burst = Instant::now() - Duration::from_millis(10);
            self.next =
                self.next.max(burst) + Duration::from_secs_f64(bytes as f64 / self.rate as f64);
        }
    }
    fn available(&self) -> bool {
        self.rate == 0 || self.next <= Instant::now()
    }
}

pub(crate) struct Bandwidth {
    send: Pacer,
    receive: Pacer,
}
impl Bandwidth {
    pub fn new() -> Self {
        let policy = POLICY.get().unwrap();
        Self {
            send: Pacer::new(policy.upload),
            receive: Pacer::new(policy.download),
        }
    }
    pub fn sending(&self) -> bool {
        self.send.available()
    }
    pub fn receiving(&self) -> bool {
        self.receive.available()
    }
    pub fn sent(&mut self, bytes: usize) {
        self.send.consume(bytes);
    }
    pub fn received(&mut self, bytes: usize) {
        self.receive.consume(bytes);
    }
    pub fn batch_size(&self) -> usize {
        if self.receive.rate == 0 { 64 } else { 1 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cluster_identifier_preserves_fourth_character() {
        assert_eq!(pop_code(0x00686b67), "hkg");
        assert_eq!(pop_code(0x34686b67), "hkg4");
        assert_eq!(city(&pop_code(0x34686b67)), "Hong Kong");
    }
}
