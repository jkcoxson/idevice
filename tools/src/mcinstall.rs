use std::path::PathBuf;

use idevice::{
    IdeviceService,
    mcinstall::{EraseOptions, EraseOutcome, McInstallClient},
    provider::IdeviceProvider,
};
use jkcli::{CollectedArguments, JkArgument, JkCommand, JkFlag};
use plist_macro::pretty_print_dictionary;

pub fn register() -> JkCommand {
    JkCommand::new()
        .help("Manage configuration profiles and erase the device")
        .with_subcommand(
            "list",
            JkCommand::new().help("List configuration profiles installed on the device"),
        )
        .with_subcommand(
            "cloud-config",
            JkCommand::new().help("Print the cloud configuration, including supervision"),
        )
        .with_subcommand(
            "install",
            JkCommand::new()
                .help("Send a configuration profile for the user to approve")
                .with_argument(
                    JkArgument::new()
                        .with_help("Path to the .mobileconfig file")
                        .required(true),
                ),
        )
        .with_subcommand(
            "remove",
            JkCommand::new()
                .help("Remove a configuration profile")
                .with_argument(
                    JkArgument::new()
                        .with_help("Identifier of the profile to remove")
                        .required(true),
                ),
        )
        .with_subcommand(
            "erase",
            JkCommand::new()
                .help("Erase all content and settings. This cannot be undone")
                .with_flag(JkFlag::new("force").with_help("Required to erase the device"))
                .with_flag(JkFlag::new("keep-esim").with_help("Keep the eSIM"))
                .with_flag(
                    JkFlag::new("skip-proximity-setup")
                        .with_help("Skip the offer to set up from a nearby device"),
                ),
        )
        .subcommand_required(true)
}

pub async fn main(arguments: &CollectedArguments, provider: Box<dyn IdeviceProvider>) {
    let (sub_name, sub_args) = arguments.first_subcommand().expect("No subcommand passed");
    let mut sub_args = sub_args.clone();

    if sub_name == "erase" && !sub_args.has_flag("force") {
        eprintln!("This erases everything on the device. Pass --force to continue.");
        std::process::exit(1);
    }

    let mut client = McInstallClient::connect(&*provider)
        .await
        .expect("Unable to connect to MCInstall");

    match sub_name.as_str() {
        "list" => {
            let profiles = client
                .get_profile_list()
                .await
                .expect("Failed to list profiles");
            for profile in profiles {
                println!(
                    "{}: {}",
                    profile.identifier,
                    pretty_print_dictionary(&profile.metadata)
                );
            }
        }
        "cloud-config" => {
            let config = client
                .get_cloud_configuration()
                .await
                .expect("Failed to get the cloud configuration");
            println!("{}", pretty_print_dictionary(&config));
        }
        "install" => {
            let path = sub_args
                .next_argument::<PathBuf>()
                .expect("No profile path passed");
            let profile = tokio::fs::read(path).await.expect("Unable to read profile");
            client
                .install_profile(profile)
                .await
                .expect("Failed to install profile");
            println!("Profile sent. Unless the device is supervised, approve it in Settings.");
        }
        "remove" => {
            let identifier = sub_args
                .next_argument::<String>()
                .expect("No identifier passed");
            client
                .remove_profile(&identifier)
                .await
                .expect("Failed to remove profile");
        }
        "erase" => {
            let options = EraseOptions {
                preserve_data_plan: sub_args.has_flag("keep-esim"),
                disallow_proximity_setup: sub_args.has_flag("skip-proximity-setup"),
            };
            match client.erase_device(options).await.expect("Failed to erase") {
                EraseOutcome::Acknowledged => println!("The device accepted the erase."),
                EraseOutcome::NoResponse => println!(
                    "Erase sent, but the device did not answer. Check its screen before trying again."
                ),
            }
        }
        _ => unreachable!(),
    }
}
