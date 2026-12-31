use crate::extensions::OcrTarget;
use crate::i18n::keys::CommandKey as Key;

/// 返回美式英文 操作失败的根因文案。
pub fn label(key: Key) -> &'static str {
    match key {
        Key::ExportNoGroups => "Select at least one group or Ungrouped",
        Key::ExportPreviewChanged => "Export data changed. Preview again before confirming",
        Key::ExportEmpty => "There are no records to export in this scope",
        Key::ExportInvalidTarget => {
            "Choose a valid export folder or a file path with the matching extension"
        }
        Key::ExportExcelLimit => {
            "Content exceeds Excel cell or row limits. Use Markdown or a smaller scope"
        }
        Key::BackupPartialOverwrite => {
            "This backup contains only some records. Import it with Merge instead"
        }

        Key::DragSourceFilesMissing => "The dragged source files no longer exist",
        Key::DragImageMissing => "The image file no longer exists",
        Key::DragTextEmpty => "Text content is empty",
        Key::ExternalUrlUnsupported => "Only links starting with http or https can be opened",
        Key::FragmentUnavailable => "The selected text is no longer in this record",
        Key::SelectionMixedKinds => "Text can't be merged with images or files",
        Key::SelectionFilesMissing => "None of the selected images or files exist anymore",
        Key::MergeEditTextOnly => "Merge editing needs at least two text items",
        Key::ContentNotCaptured => "This content isn't saved under the current capture settings",
        Key::QrCodeNotFound => "No QR code was found in this image",
        Key::SplitTextOnly => "Only text records can be split into words",
        Key::SplitSensitiveRedacted => "Sensitive content is redacted and can't be split",
        Key::TranslateUnavailable => "The translation extension is not enabled",
        Key::ScreenshotNeedsOcr if !OcrTarget::Screenshot.allows_system() => "Select a PP-OCR model in Extensions → Screenshot",
        Key::ScreenshotNeedsOcr => "Install and enable Text recognition in Extensions",
        Key::ScreenshotOcrFailed if !OcrTarget::Screenshot.allows_system() => "PP-OCR recognition failed. Retry or change the model in Screenshot settings.",
        Key::ScreenshotOcrFailed => "Text recognition failed. Try again.",
        Key::TranslationMisaligned => "The translation did not match the source paragraphs. The original was kept.",
        Key::TranslateNotTranslatable => {
            "This item cannot be translated: only non-sensitive text up to 5,000 characters is supported"
        }
        Key::TranslateNotConfigured => {
            "Fill in the AI endpoint address and model under Preferences → Extensions → Translation first"
        }
        Key::ScreenshotTranslateTimeout => "Screenshot translation timed out. Retry or switch translation services.",
        Key::TranslateOffline => "Translation is unavailable in offline mode",
        Key::TranslationMissing => "This item has no translation yet",
        Key::PortableStorageFixed => {
            "KwikPaste Portable always keeps its data in the data folder next to the app"
        }
        Key::StorageInsufficientSpace => "There is not enough free space on the target disk to move your data",
        Key::StorageSpaceUnavailable => "Cannot read the target disk’s free space. Check folder permissions and connectivity",
        Key::StorageTargetHasData => "The target directory already contains KwikPaste data",
        Key::StorageInsideInstallDir => "The data directory can't be inside the KwikPaste install folder; it may be deleted on uninstall or reinstall",
        Key::StorageCustomUnavailable => "The custom data directory is unavailable. Reconnect it and restart KwikPaste before changing directories",
        Key::OfflineMode => "Offline mode is on. Turn it off in Preferences → General → More options",
        Key::SyncNotRunning => "Turn on LAN sync first",
        Key::SyncInvalidCode => "The pairing code is 6 digits",
        Key::RemoteInvalidCode => "The pairing code is 8 digits",
        Key::SyncWrongCode => "The pairing code is incorrect",
        Key::SyncPairingUnavailable => {
            "The pairing code has expired. Refresh it on the other device"
        }
        Key::SyncUnreachable => {
            "Can't reach this device. Make sure both are on the same network and LAN sync is on"
        }
        Key::SyncInvalidAddress => "Enter an address like 192.168.1.8:41573 or [fe80::1%12]:41573",
        Key::SyncIncompatible => {
            "The other device runs an incompatible KwikPaste version. Update both to the latest"
        }
        Key::SyncPeerOutdated => "The other device runs an older KwikPaste. Update it first",
        Key::SyncSelfOutdated => "This device runs an older KwikPaste. Update it first",
        Key::SyncNotPaired => "This device isn't paired yet. Pair it with a code first",
        Key::SyncDeviceNotFound => "This device is no longer in the nearby list",
        Key::SyncSelfPairing => "You can't pair this device with itself",
        Key::RemoteNotConfigured => "This device hasn't joined a sync group",
        Key::RemoteAlreadyConfigured => "This device is already in a sync group. Leave it first",
        Key::RemoteInvalidUrl => "The server address starts with http:// or https://, like http://192.168.1.8:8686",
        Key::RemoteUnreachable => "Can't reach the sync server. Check the network and the server address",
        Key::RemoteServerError => "The sync server ran into an error. Try again later",
        Key::RemoteLocalStorageError => "Can't access local sync data. Check disk space and file locks, then try again",
        Key::RemoteServerToken => "The server token is incorrect",
        Key::RemoteRevoked => "This device is no longer in the sync group",
        Key::RemoteCodeInvalid => "The pairing code is invalid or has expired",
        Key::RemoteInviterOffline => "Keep the device showing the pairing code online",
        Key::RemotePairingTimeout => "The device showing the pairing code didn't respond. Try again",
        Key::RemoteGroupFull => "The sync group has reached its device limit",
        Key::RemoteRateLimited => "Too many requests. Try again later",
        Key::RemoteServerOutdated => "The sync server is outdated. Update the server first",
        Key::RemoteIncompatible => {
            "The sync server isn't compatible with this KwikPaste version. Update both to the latest"
        }
    }
}
