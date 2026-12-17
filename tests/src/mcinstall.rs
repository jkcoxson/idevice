use crate::run_test;
use idevice::{IdeviceService, provider::IdeviceProvider, services::mcinstall::McInstallClient};

pub async fn run_tests(provider: &dyn IdeviceProvider, success: &mut u32, failure: &mut u32) {
    let mut client = match McInstallClient::connect(provider).await {
        Ok(c) => c,
        Err(e) => {
            println!("  mcinstall: cannot connect ({e}), skipping remaining tests");
            *failure += 1;
            return;
        }
    };

    run_test!("mcinstall: get_profile_list", success, failure, async {
        let profiles = client.get_profile_list().await?;
        println!("({} profiles)", profiles.len());
        Ok::<(), idevice::IdeviceError>(())
    });

    run_test!(
        "mcinstall: get_cloud_configuration",
        success,
        failure,
        async { client.get_cloud_configuration().await.map(|_| ()) }
    );
}
