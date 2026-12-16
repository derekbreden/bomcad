# Team server deployment plan

A team can choose where to keep its records, bring a coworker into the same company, and get
back to work after losing the server. Build the versioned team server kit first, then a Render
Blueprint and one cloud VM template. Extend the same release to the machines and platforms
teams already use.

## The server each route runs

Bomcad publishes a Linux container for amd64 and arm64 and standalone server archives for
Linux, macOS and Windows. The [team server guide](README.md) describes Compose with Caddy or
the standalone server behind an HTTPS proxy. Build on that distribution and the recovery
work in the [hosting runbook](hosting/README.md). [Release assets](https://github.com/derekbreden/bomcad/releases/latest)

- Run one active server in multi-user mode. Give the container a writable, persistent
  `/data` on the server's filesystem or an attached block disk. Preserve the whole workspace,
  including the account database, vault key, company databases, models and attachments.
  Use network or object storage for independent backup copies. [SQLite WAL and storage](https://sqlite.org/wal.html)
- Give the operator a way to claim the initial administrator account before the setup is
  exposed to others. Use the team address for HTTPS, secure cookies and the allowed browser
  origin. Use the existing sign-in and roles when a coworker joins. Check that the proxy
  supports live updates to a second browser. Use `/api/status` for the platform's health check.
- Keep installation, updates and recovery on the same published server across providers.
  Provider files supply the machine or service, storage and network settings. The release
  supplies Bomcad.

## Versioned team server kit

Publish `bomcad-team-server.tar.gz` with each server release and include it in
`SHA256SUMS.txt`. Assemble it from the same sources as the current Compose setup after the
release image is published. Include the Compose file pinned to that release's multi-architecture
image digest, the environment example, optional Caddy, and the instructions and tools to
start, back up, restore and update it. Let an operator with an existing HTTPS proxy use
their own. Give the public setup guide and release notes the same download so the files and
instructions travel together.

Use the kit on a generic Linux VPS, a Linux VM in a cloud account, an office Linux server
and a compatible NAS. Make writable storage and the chosen team address clear at setup.
An operator should be able to find the running version and tell where both the live records
and the backups reside.

Use the existing recovery approach to make encrypted, consistent whole-workspace copies
outside the server. Record the release with each backup. Restore a named backup to a fresh
volume, start it on its recorded release, and check it before serving traffic. Keep the
recovery credentials and any hostname or certificate setup independently available. If a
company links to CAD files outside the workspace, give the operator a way to account for
those files in recovery. A company export moves company records into another workspace.
The whole-server backup brings back the existing accounts, roles and vault key as well.

During an upgrade, pause writes for the final backup and cutover. Check the new release on
a restored copy before switching the team over. If preparation fails, leave the original
workspace available to the previous release. After the team starts writing to the upgraded
server, account for those writes in any recovery. Base the implementation and proof on
the checks in the [hosting recovery rehearsal](hosting/rehearse.py).

## Render Blueprint and one cloud VM template

**Deploy to Render** opens a service review in the operator's account. Ship a `render.yaml`
with the pinned image, one paid web service, a writable persistent disk at `/data`, Render's
HTTPS and the server health check. Set the allowed origin for the address the team will use.
Render exposes the disk only to the running service, so the backup operation needs access
there. Rehearse a consistent off-server copy and restore onto a fresh disk. Show the team
what the brief redeploy outage looks like and verify that the same records reopen afterward.
[Render deploy button](https://render.com/docs/deploy-to-render) · [Blueprint reference](https://render.com/docs/blueprint-spec) · [Persistent disks](https://render.com/docs/disks)

**Deploy to AWS** opens a prefilled CloudFormation review for one Linux EC2 instance with an
encrypted EBS data disk. Bootstrap it with the versioned kit. Keep the data disk when replacing
the machine, and make its retention and charges clear when removing the stack. Use AWS as the
reference. If an interested team needs Azure first, build the equivalent **Deploy to Azure**
path with an Azure Resource Manager template, a Linux VM and a managed data disk. Keep the
install and recovery behavior in the kit whichever provider is chosen first.
[AWS deployment links](https://docs.aws.amazon.com/AWSCloudFormation/latest/UserGuide/cfn-console-create-stacks-quick-create-links.html) · [EBS volumes](https://docs.aws.amazon.com/ebs/latest/userguide/ebs-volumes.html) · [Azure deployment button](https://learn.microsoft.com/en-us/azure/azure-resource-manager/templates/deploy-to-azure-button) · [Azure managed disks](https://learn.microsoft.com/en-us/azure/virtual-machines/managed-disks-overview)

From the team server guide, let the operator find instructions for their own server or
their cloud. Lead with the provider on a provider-specific page. Each deploy button takes
the operator through that provider's review and approval. Show whose account runs it,
which resources incur charges, what permissions and network access are needed, and how
the operator gets the team address and first sign-in. Put a route on the public setup page
once the released artifact has completed the install and recovery journey on that platform.

## Packages for environments teams already use

Choose the next package from the environment an operator brings and the decision that
blocks them. Each package runs the same team server and uses the same recovery procedure.

| Environment | Artifact and useful proof |
| --- | --- |
| Windows Server | A signed Windows x64 team server MSI that runs the native server as a service. Start before desktop sign-in, keep records under a private local workspace and make the HTTPS setup clear. Include the STEP runtime or make its service-visible dependency explicit during setup. Establish that a coworker can sign in and import a STEP model, and that the company survives a reboot, an upgrade and a reinstall. |
| NAS or an existing app panel | A Compose import or template for the platform the team already uses. Use a compatible image and storage local to the host. Let the existing proxy handle HTTPS when it is already in place. Verify the company after an update on that device and after restoring its backup to a fresh volume. |
| Kubernetes | A single-instance Helm chart with persistent block storage, exclusive access to the live workspace during updates and the team's existing Ingress and TLS. Verify that recreating the pod reopens the company and that a clean namespace can recover it from backup. |
| An offline or appliance installation | Supply checksummed image archives with every required container, or a ready-to-boot VM image in the format the team uses. Start with an empty image cache or a fresh VM import and the external network disconnected. Verify that the operator can claim the server, bring in a coworker, update from a release bundle and restore a backup with the supplied artifacts. |
| A marketplace or app catalog | Use the provider's listing or catalog package to deliver an already exercised installation. Verify that installing through the listing reaches the same server release, setup and recovery instructions. |

[Synology Compose projects](https://kb.synology.com/en-us/DSM/help/ContainerManager/docker_project?version=7) · [TrueNAS custom apps](https://apps.truenas.com/managing-apps/installing-custom-apps/) · [Portainer stacks](https://docs.portainer.io/user/docker/stacks/add) · [Kubernetes storage access](https://kubernetes.io/docs/concepts/storage/persistent-volumes/#access-modes)

## Prove the whole handoff

Start with an operator who has a plausible reason to share records and an environment they
already use. Give them the public entry point and a clean test environment. Have them
choose a route, install from the published artifact and invite a coworker. In a second
browser, the coworker opens the same company, does a recognizable piece of work and finds
the record and its attachment again. Verify that the coworker's permission to do that work
does not also give them an administrator's access to backup and restore.

On a disposable installation, reopen the company after a restart and a release update.
Exercise a failed update and verify that the original workspace is still usable. Then use
only the independent backup and the recovery instructions to replace the server and disk.
Both people sign in with their original roles, see the same records and files, and can
save another change. Capture how old the recovered records were and how long it took the
team to get back to work.

Use the [UX bar](../bars/ux/README.md#how-it-is-judged) to report the earliest place the
operator or coworker needed help. Show what they could do from the public route. Mark any
step the tester supplied or skipped so a successful restore cannot stand in for an
installation nobody tried.
