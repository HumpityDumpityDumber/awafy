use crate::auth::{self, poll_login};
use crate::https::ApiClient;
use crate::models::Session;
use anyhow::{Error, Result};
use tracing::{debug, info};

pub async fn login() -> Result<(), Error> {
    let device_id = auth::get_device_id()?;
    let device_name = auth::get_device_name(&device_id)?;
    debug!("device id: {}\n device name: {}", &device_id, &device_name);
    let api = ApiClient::new()?;

    let code = api.get_code().await?;
    info!("CODE: {}", code.code);

    let credentials: Session = poll_login(&api, &code, &device_id, &device_name).await?;

    info!(
        "This is your refresh token: {}
Set the environment variable AWAFY_TOKEN to this value before running awafy in daemon mode.",
        credentials.refresh_token
    );

    Ok(())
}
