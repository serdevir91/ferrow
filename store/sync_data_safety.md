# Play Data safety: what changes with Android sync

The form declares this since 0.0.20; payment cards, names, addresses and phone numbers were added for 0.0.35 (2026-12-27). Sync is the reason, because data now leaves the device. The app sends it to the user's own Google Drive, never to an Erdevir Labs server.

## What the sync feature does
- It is optional and off by default. The user turns it on with Settings > Sync > "Sign in with Google", separately for each profile. Incognito never syncs.
- Data goes from the device straight to the user's own Google Drive, into a visible folder named "Ferrow Sync". The OAuth scope is `drive.file`, so the app sees only files it made. Ferrow has no backend, and the developer cannot read this data.
- Each data type has its own switch: bookmarks, browsing history (last 90 days), open tabs (URL + title), notes, passwords, payment cards and addresses.
- Passwords, payment cards and addresses sync only after the user sets a sync passphrase. The security code of a card is never saved. They are encrypted end to end on the device (AES-256-GCM, key from PBKDF2 210 000 from the passphrase) before upload. Google cannot read them, and neither can the developer.
- All traffic goes over HTTPS (TLS) to googleapis.com.
- Deletion: "Sign out" with "Also delete Ferrow Sync data from Google Drive" deletes the folder. The user can also delete the folder in Google Drive at any time.
- The app gets the account email from the Android account picker. It shows the email in Settings and does not send it anywhere.

## Suggested answers in the Console form
Google's guidance: data sent to a service that the user controls and links (here, their own Drive) can count as "transferred off the device". The safe choice is to declare it as collected, with these properties: not shared with third parties, processed ephemerally = No, optional, encrypted in transit, and the user can request deletion.

- Does your app collect or share any of the required user data types? **Yes**
- Is all of the user data collected by your app encrypted in transit? **Yes**
- Do you provide a way for users to request that their data is deleted? **Yes** (in-app: Sync > Sign out > delete from Drive; or delete the "Ferrow Sync" Drive folder)
- Data types to declare. For each one: **Collected: yes, Shared: no, Optional, Purpose = App functionality**.
  - Personal info > **Email address**: the linked Google account, used for sign-in only.
  - Web browsing > **Web browsing history**: history and open tabs.
  - App activity > **Other user-generated content**: bookmarks and notes.
  - Personal info > **Other info**: saved passwords (usernames and passwords). They are end-to-end encrypted, and only with a sync passphrase.
  - Financial info > **User payment info**: saved payment cards (number, name, expiry). They are end-to-end encrypted, and only with a sync passphrase.
  - Personal info > **Name**, **Address**, **Phone number**: saved addresses. They are end-to-end encrypted, and only with a sync passphrase.
  - Note for the form: none of this is used for analytics, advertising or account management, and none of it is shared.
- Privacy policy: add a "Sync" paragraph that says the same as above. Say that data is stored in the user's own Google Drive, and that the developer has no access.

## Other Console points
- Google OAuth verification: the scope `drive.file` is non-sensitive, and `userinfo.email` is basic. The consent screen of project ferrow-518307 needs its app name, logo, privacy policy URL and homepage to match the listing before it leaves "Testing". In Testing mode only listed test users can sign in.
- New permission `RECEIVE_BOOT_COMPLETED`: it keeps the 6 h sync job after a reboot. It is a normal permission and needs no declaration.
- No foreground service was added, so no foreground service declaration is needed.
