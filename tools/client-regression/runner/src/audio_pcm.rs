use alsa::pcm::{Access, Format, HwParams, PCM};
use alsa::{Direction, ValueOr};
use serde::Serialize;

pub struct Endpoint {
    pub role: &'static str,
    pub device: &'static str,
    pub direction: Direction,
    pub access: Access,
    pub buffer: i64,
}

#[derive(Serialize)]
pub struct Parameters {
    pub role: &'static str,
    pub device: &'static str,
    pub setter_mode: &'static str,
    pub nonblocking_open: bool,
    pub requested: ParameterValues,
    pub actual: ParameterValues,
}

#[derive(Serialize)]
pub struct ParameterValues {
    pub rate: u32,
    pub period: i64,
    pub buffer: i64,
    pub channels: u32,
    pub format: String,
    pub access: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_threshold: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avail_min: Option<i64>,
}

macro_rules! stage {
    ($endpoint:expr, $operation:expr, $result:expr) => {
        $result.map_err(|error| {
            format!(
                "{} ({}): {}: {}",
                $endpoint.role, $endpoint.device, $operation, error
            )
        })?
    };
}

pub fn configure(
    endpoint: &Endpoint,
    near: bool,
    nonblocking: bool,
) -> Result<(PCM, Parameters), String> {
    let pcm = stage!(
        endpoint,
        "open",
        PCM::new(endpoint.device, endpoint.direction, nonblocking)
    );
    {
        let hw = stage!(endpoint, "hw_params_any", HwParams::any(&pcm));
        stage!(endpoint, "set_channels", hw.set_channels(2));
        if near {
            stage!(
                endpoint,
                "set_rate_near",
                hw.set_rate_near(48_000, ValueOr::Nearest)
            );
        } else {
            stage!(endpoint, "set_rate", hw.set_rate(48_000, ValueOr::Nearest));
        }
        stage!(endpoint, "set_format", hw.set_format(Format::s16()));
        stage!(endpoint, "set_access", hw.set_access(endpoint.access));
        stage!(
            endpoint,
            "set_buffer_size",
            hw.set_buffer_size(endpoint.buffer)
        );
        if near {
            stage!(
                endpoint,
                "set_period_size_near",
                hw.set_period_size_near(128, ValueOr::Nearest)
            );
        } else {
            stage!(
                endpoint,
                "set_period_size",
                hw.set_period_size(128, ValueOr::Nearest)
            );
        }
        stage!(endpoint, "install_hw_params", pcm.hw_params(&hw));
    }
    let parameters = {
        let hw = stage!(endpoint, "current_hw_params", pcm.hw_params_current());
        let sw = stage!(endpoint, "current_sw_params", pcm.sw_params_current());
        let buffer = stage!(endpoint, "get_buffer_size", hw.get_buffer_size());
        let period = stage!(endpoint, "get_period_size", hw.get_period_size());
        if endpoint.access == Access::MMapInterleaved {
            if buffer < period {
                return Err(format!("{}: buffer is smaller than period", endpoint.role));
            }
            stage!(
                endpoint,
                "set_start_threshold",
                sw.set_start_threshold(buffer - period)
            );
            stage!(endpoint, "set_avail_min", sw.set_avail_min(period));
            stage!(endpoint, "install_sw_params", pcm.sw_params(&sw));
        }
        let sw = stage!(endpoint, "current_sw_params", pcm.sw_params_current());
        Parameters {
            role: endpoint.role,
            device: endpoint.device,
            setter_mode: if near { "near" } else { "exact" },
            nonblocking_open: nonblocking,
            requested: ParameterValues {
                rate: 48_000,
                period: 128,
                buffer: endpoint.buffer,
                channels: 2,
                format: format!("{:?}", Format::s16()),
                access: format!("{:?}", endpoint.access),
                start_threshold: None,
                avail_min: None,
            },
            actual: ParameterValues {
                rate: stage!(endpoint, "get_rate", hw.get_rate()),
                period,
                buffer,
                channels: stage!(endpoint, "get_channels", hw.get_channels()),
                format: format!("{:?}", stage!(endpoint, "get_format", hw.get_format())),
                access: format!("{:?}", stage!(endpoint, "get_access", hw.get_access())),
                start_threshold: Some(stage!(
                    endpoint,
                    "get_start_threshold",
                    sw.get_start_threshold()
                )),
                avail_min: Some(stage!(endpoint, "get_avail_min", sw.get_avail_min())),
            },
        }
    };
    Ok((pcm, parameters))
}
