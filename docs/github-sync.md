# GitHub private repository sync (Windows)

Quiet can use a dedicated private GitHub repository for one local notebook folder per Windows installation. This is independent of Quiet Cloud and does not require a server of your own.

1. Create a [fine-grained GitHub token](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens) for that repository only. Give it **Contents: Read and write**. Do not put the token in a note or commit it.
2. Open **Settings → Sync → GitHub private repository sync**. Choose the notebook folder, enter the repository URL and paste the token. Click **Connect repository**, then **Sync now**. The token is kept in Windows Credential Manager, not in the notebook or settings JSON.
3. On another Windows computer, choose a new empty local folder and connect it to the same repository. If the local folder and repository both have notes, Quiet stops until you explicitly choose **Merge and sync**. Conflicting versions are left together as a local original and a conflict copy.
4. Enable **Automatic sync** if you want Quiet to upload shortly after a save and check GitHub every two minutes while it is open. The app does not sync while closed.

Images and attachments saved inside the notebook travel with the notes; external file paths do not. In a Markdown note, an attachment is stored as an ordinary relative link to its copied file. Files over 25 MiB are not uploaded and are reported in Settings. Deleting a synced file can propagate to other devices, and old versions may remain in GitHub commit history. Disconnecting only removes this computer's active connection and credential; it does not delete files or the repository.
