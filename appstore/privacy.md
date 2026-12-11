# App privacy answers

App Store Connect › App Privacy. The answer for every data type is **Data Not Collected**:
"collect" means sending data off the device, and Bomcad sends nothing.

| Question | Answer | Why it is true |
| --- | --- | --- |
| Do you or your third-party partners collect data from this app? | No, we do not collect data | The app's sandbox has no outgoing network entitlement (`com.apple.security.network.client` is absent from `app/project.yml`), so it cannot send anything. It has no analytics, crash reporting or advertising code. |
| Contact info, health, financial, location, contacts, user content, browsing and search history, identifiers, purchases, usage data, diagnostics, sensitive info, other data | Not collected | Nothing leaves the Mac. The folders the person opens are read on the Mac; pictures, converted models and check results are kept in the app's own container. |
| Tracking | No | No identifiers, no third-party SDKs, no network client. |

## What the app does touch, for the review notes and the privacy page

- It reads folders the person opens (`com.apple.security.files.user-selected.read-write`) and
  remembers them (`com.apple.security.files.bookmarks.app-scope`). It writes into a project
  folder only when the person saves a picture there.
- It keeps a cache in its container: part pictures, models converted from STEP, check results,
  and the size and time of model files it has seen. Open tabs and the agent token are kept in
  its container's Application Support.
- `com.apple.security.network.server` lets it listen for agent apps on 127.0.0.1 when the person
  turns the connection on. That is a listening socket on the same Mac, not collection.

Privacy Policy URL: https://bomcad.com/privacy/
