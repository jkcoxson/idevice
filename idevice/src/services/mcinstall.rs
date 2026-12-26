//! iOS configuration profile and device management (MCInstall) client
//!
//! Lists, installs and removes configuration profiles, reads the supervision
//! settings and erases the device. Provisioning profiles are handled by misagent.

use plist::{Dictionary, Value};
use tracing::warn;

use crate::{Idevice, IdeviceError, IdeviceService, obf};

/// Client for interacting with the iOS MCInstall service
#[derive(Debug)]
pub struct McInstallClient {
    /// The underlying device connection with established MCInstall service
    pub idevice: Idevice,
}

/// A configuration profile installed on the device
#[derive(Debug, Clone, PartialEq)]
pub struct InstalledProfile {
    /// The profile's `PayloadIdentifier`
    pub identifier: String,
    /// What the device reports about the profile, such as `PayloadDisplayName`,
    /// `PayloadUUID` and `PayloadVersion`
    pub metadata: Dictionary,
}

/// Choices the device applies when it is erased
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EraseOptions {
    /// Keep the eSIM. When false, the eSIM is deleted with everything else.
    pub preserve_data_plan: bool,
    /// Skip the offer to set the device up from another one nearby
    pub disallow_proximity_setup: bool,
}

/// What is known after an erase was sent
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EraseOutcome {
    /// The device said it will erase
    Acknowledged,
    /// The connection ended without an answer. A device can drop the connection as
    /// it starts to erase, but a pulled cable looks the same, so check the device
    /// before sending another erase.
    NoResponse,
}

#[cfg(feature = "rsd")]
impl crate::RsdService for McInstallClient {
    fn rsd_service_name() -> std::borrow::Cow<'static, str> {
        obf!("com.apple.mobile.MCInstall.shim.remote")
    }

    async fn from_stream(stream: Box<dyn crate::ReadWrite>) -> Result<Self, IdeviceError> {
        let mut stream = Idevice::new(stream, "");
        stream.rsd_checkin().await?;
        Ok(Self::new(stream))
    }
}

impl IdeviceService for McInstallClient {
    /// Returns the MCInstall service name as registered with lockdownd
    fn service_name() -> std::borrow::Cow<'static, str> {
        obf!("com.apple.mobile.MCInstall")
    }

    async fn from_stream(idevice: Idevice) -> Result<Self, IdeviceError> {
        Ok(Self::new(idevice))
    }

    fn get_socket(&mut self) -> Option<&mut Box<dyn crate::ReadWrite>> {
        self.idevice.socket.as_mut()
    }
}

impl McInstallClient {
    /// Creates a new MCInstall client from an existing device connection
    ///
    /// # Arguments
    /// * `idevice` - Pre-established device connection
    pub fn new(idevice: Idevice) -> Self {
        Self { idevice }
    }

    /// Lists the installed configuration profiles, in the device's order
    ///
    /// # Errors
    /// Returns `IdeviceError` if communication fails, the device refuses or the
    /// response is malformed
    pub async fn get_profile_list(&mut self) -> Result<Vec<InstalledProfile>, IdeviceError> {
        let mut res = self
            .request(crate::plist!({ "RequestType": "GetProfileList" }))
            .await?;

        let Some(Value::Array(identifiers)) = res.remove("OrderedIdentifiers") else {
            warn!("GetProfileList did not return OrderedIdentifiers");
            return Err(IdeviceError::UnexpectedResponse(
                "missing OrderedIdentifiers array in GetProfileList response".into(),
            ));
        };
        let mut metadata = res
            .remove("ProfileMetadata")
            .and_then(Value::into_dictionary)
            .unwrap_or_default();

        identifiers
            .into_iter()
            .map(|identifier| {
                let identifier = identifier.into_string().ok_or_else(|| {
                    IdeviceError::UnexpectedResponse(
                        "OrderedIdentifiers contains a non-string entry".into(),
                    )
                })?;
                let metadata = metadata
                    .remove(&identifier)
                    .and_then(Value::into_dictionary)
                    .unwrap_or_default();
                Ok(InstalledProfile {
                    identifier,
                    metadata,
                })
            })
            .collect()
    }

    /// Reads the cloud configuration, which holds the supervision settings
    /// (`IsSupervised`)
    ///
    /// # Errors
    /// Returns `IdeviceError` if communication fails, the device refuses or the
    /// response is malformed
    pub async fn get_cloud_configuration(&mut self) -> Result<Dictionary, IdeviceError> {
        self.request(crate::plist!({ "RequestType": "GetCloudConfiguration" }))
            .await?
            .remove("CloudConfiguration")
            .and_then(Value::into_dictionary)
            .ok_or_else(|| {
                warn!("GetCloudConfiguration did not return a dictionary");
                IdeviceError::UnexpectedResponse(
                    "missing CloudConfiguration dictionary in response".into(),
                )
            })
    }

    /// Sends a configuration profile to the device
    ///
    /// `Ok(())` means the device accepted the profile for review. On an unsupervised
    /// device, the user still has to approve it in Settings.
    ///
    /// # Arguments
    /// * `profile` - The contents of the `.mobileconfig` file
    ///
    /// # Errors
    /// Returns `IdeviceError` if communication fails or the device refuses the profile
    pub async fn install_profile(&mut self, profile: Vec<u8>) -> Result<(), IdeviceError> {
        self.request(crate::plist!({
            "RequestType": "InstallProfile",
            "Payload": profile
        }))
        .await?;
        Ok(())
    }

    /// Removes an installed configuration profile
    ///
    /// Removing an MDM profile also ends the device's enrollment.
    ///
    /// # Arguments
    /// * `identifier` - The profile's `PayloadIdentifier`
    ///
    /// # Errors
    /// Returns `IdeviceError::NotFound` if no such profile is installed, or another
    /// `IdeviceError` if communication fails or the device refuses
    pub async fn remove_profile(&mut self, identifier: &str) -> Result<(), IdeviceError> {
        let mut profile = self
            .get_profile_list()
            .await?
            .into_iter()
            .find(|profile| profile.identifier == identifier)
            .ok_or(IdeviceError::NotFound)?;

        let uuid = profile.metadata.remove("PayloadUUID").ok_or_else(|| {
            IdeviceError::UnexpectedResponse("missing PayloadUUID in profile metadata".into())
        })?;
        let version = profile
            .metadata
            .remove("PayloadVersion")
            .unwrap_or_else(|| Value::from(1));

        // The device expects the target as a plist document inside the request.
        let mut target = Vec::new();
        crate::plist!({
            "PayloadType": "Configuration",
            "PayloadIdentifier": identifier,
            "PayloadUUID": uuid,
            "PayloadVersion": version
        })
        .to_writer_xml(&mut target)?;

        self.request(crate::plist!({
            "RequestType": "RemoveProfile",
            "ProfileIdentifier": target
        }))
        .await?;
        Ok(())
    }

    /// Erases all content and settings. This cannot be undone.
    ///
    /// The request is sent once. Nothing here checks Find My or Activation Lock.
    ///
    /// # Arguments
    /// * `options` - What to keep and what to skip during setup
    ///
    /// # Returns
    /// Whether the device answered. Neither outcome proves that the erase finished.
    ///
    /// # Errors
    /// Returns `IdeviceError` if there is no connection, the device refuses or its
    /// answer is malformed
    pub async fn erase_device(
        &mut self,
        options: EraseOptions,
    ) -> Result<EraseOutcome, IdeviceError> {
        let res = self
            .request(crate::plist!({
                "RequestType": "EraseDevice",
                "PreserveDataPlan": options.preserve_data_plan,
                "DisallowProximitySetup": options.disallow_proximity_setup
            }))
            .await;

        match res {
            Ok(_) => Ok(EraseOutcome::Acknowledged),
            // The request may have arrived even if the connection broke while sending it.
            Err(IdeviceError::Socket(e)) => {
                warn!("Connection ended without an answer to the erase: {e}");
                Ok(EraseOutcome::NoResponse)
            }
            Err(e) => Err(e),
        }
    }

    /// Sends a request and returns the response if the device acknowledged it
    async fn request(&mut self, req: Value) -> Result<Dictionary, IdeviceError> {
        self.idevice.send_plist(req).await?;
        let res = self.idevice.read_plist().await?;

        match res.get("Status").and_then(Value::as_string) {
            Some("Acknowledged") => Ok(res),
            Some(status) => Err(IdeviceError::UnknownErrorType(
                error_chain(&res).unwrap_or_else(|| status.to_string()),
            )),
            None => {
                warn!("MCInstall response has no status");
                Err(IdeviceError::UnexpectedResponse(
                    "missing Status string in MCInstall response".into(),
                ))
            }
        }
    }
}

/// Joins the domain, code and description of each error in `ErrorChain`
fn error_chain(res: &Dictionary) -> Option<String> {
    let chain = res.get("ErrorChain")?.as_array()?;
    let errors: Vec<String> = chain
        .iter()
        .filter_map(Value::as_dictionary)
        .map(|error| {
            let text = |key| error.get(key).and_then(Value::as_string).unwrap_or("?");
            let code = error
                .get("ErrorCode")
                .and_then(Value::as_signed_integer)
                .map_or_else(|| "?".to_string(), |code| code.to_string());
            format!(
                "{} {code}: {}",
                text("ErrorDomain"),
                text("LocalizedDescription")
            )
        })
        .collect();
    (!errors.is_empty()).then(|| errors.join("; "))
}
