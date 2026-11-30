import type { TFunction } from 'i18next';
import { ApiError } from '../api/client';
import type { BackupRestoreResponse } from '../api/types';

export interface BackupPreview {
	file: File;
	createdAt: number | null;
	counts: Record<string, number>;
}

/** Builds the restore modal state from the server's rolled-back dry-run report, keeping only the File handle in memory */
export function backupPreviewFromReport(file: File, report: BackupRestoreResponse): BackupPreview {
	return {
		file,
		createdAt: report.createdAt > 0 ? report.createdAt : null,
		counts: { ...report.restored }
	};
}

/** Localized toast text for backup validation/format failures; `bad_request` alone would hide the reason */
export function describeBackupError(error: unknown, t: TFunction): string {
	if (error instanceof ApiError) {
		if (error.code === 'bad_request') {
			const unsupported = /^unsupported backup version:\s*(-?\d+)/.exec(error.message);
			if (unsupported) {
				return t('settings.unsupportedBackupVersion', { version: Number(unsupported[1]) });
			}
			if (error.message.startsWith('missing backup version')) {
				return t('settings.unsupportedBackupVersion', { version: t('settings.versionMissing') });
			}
			if (error.message.startsWith('invalid section:')) {
				return error.message;
			}
			return t('settings.invalidBackupFile');
		}
		if (error.code === 'payload_too_large') {
			return t('settings.backupTooLarge');
		}
		return error.message;
	}
	return t('settings.invalidBackupFile');
}
