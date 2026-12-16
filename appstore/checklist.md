# Steps only the owner can do

1. **Apple Developer Program**: already a member. In Certificates, Identifiers & Profiles,
   register the bundle IDs `com.bomcad.mac.app`, `com.bomcad.mac.app.thumbnail` and
   `com.bomcad.mac.app.preview` (from `app/project.yml`).
2. **Certificates**: create or reuse an Apple Distribution certificate (and, for a Mac App Store
   package, a Mac Installer Distribution certificate). Xcode can make both under Settings ›
   Accounts › Manage Certificates.
3. **App Store Connect record**: My Apps › + › New App, platform macOS, the name chosen from
   `listing.md`, primary language, bundle ID `com.bomcad.mac.app`, an SKU of your choosing.
4. **Signing**: set `DEVELOPMENT_TEAM` (in `app/Bomcad/Config/Local.xcconfig`, or
   `BOMCAD_TEAM_ID` for `scripts/build-app.sh`).
5. **Version**: `MARKETING_VERSION` is `2.4.23` and `CURRENT_PROJECT_VERSION` is `1` in
   `app/project.yml`; raise the build number for every upload.
6. **Export compliance**: the app uses no encryption of its own (the agent connection is plain
   HTTP on 127.0.0.1). Answer the export questions, or add `ITSAppUsesNonExemptEncryption = NO`
   to the app's Info.plist so they are not asked each upload. Your decision.
7. **Archive and upload**: in Xcode, Product › Archive on the Bomcad scheme (Release), then
   Distribute App › App Store Connect › Upload. `npm ci` in `step/` must have run first, or the
   build stops at "Copy the STEP reader".
8. **TestFlight**: add yourself as an internal tester, install the build from TestFlight for Mac,
   and run through the review notes' steps (Open the Sample, the agent switch, a STEP file).
9. **Listing**: paste `listing.md`, the privacy answers in `privacy.md`, the review notes in
   `review-notes.md`; upload the screenshots in `screenshots.md`; set the age rating
   questionnaire, price and availability.
10. **Support contact**: Apple asks that the Support URL lead to real contact information. It
    points to bomcad.com/support, which sends people to GitHub issues. Decide whether that is
    enough or add an address.
11. **Submit for review.**
