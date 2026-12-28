import { memo } from 'react';
import { useTranslation } from 'react-i18next';
import { Check, Download as DownloadIcon, RotateCw, Trash2 } from 'lucide-react';
import { chapterFileUrl } from '../api/client';
import type { Download, DownloadStatus } from '../api/types';
import { chapterLabel } from '../lib/format';
import { formatDownloadProgress } from '../lib/downloadEvents';
import { Chip, IconButton, ProgressBar } from '../components';
import type { ChipColor } from '../components';

const STATUS_META: Record<DownloadStatus, { labelKey: string; color: ChipColor }> = {
	queued: { labelKey: 'downloads.statusQueued', color: 'default' },
	downloading: { labelKey: 'downloads.statusDownloading', color: 'accent' },
	paused: { labelKey: 'downloads.statusPaused', color: 'warning' },
	finished: { labelKey: 'downloads.statusFinished', color: 'success' },
	error: { labelKey: 'downloads.statusError', color: 'danger' }
};

export interface DownloadRowProps {
	item: Download;
	selecting: boolean;
	selected: boolean;
	retryPending: boolean;
	deletePending: boolean;
	onToggleSelected: (chapterId: number) => void;
	onRetry: (chapterId: number) => void;
	onDelete: (chapterId: number) => void;
}

export const DownloadRow = memo(function DownloadRow({
	item: it,
	selecting,
	selected: isSelected,
	retryPending,
	deletePending,
	onToggleSelected,
	onRetry,
	onDelete
}: DownloadRowProps) {
	const { t } = useTranslation();
	const meta = STATUS_META[it.status];
	const chapterName = chapterLabel({
		volume_number: it.volumeNumber,
		chapter_number: it.chapterNumber,
		title: it.chapterTitle
	});
	const total = it.total ?? 0;
	const downloaded = it.downloaded ?? 0;
	return (
		<div
			className={[
				'downloads-item card',
				selecting ? 'downloads-item--selecting' : '',
				selecting && isSelected ? 'downloads-item--selected' : ''
			]
				.filter(Boolean)
				.join(' ')}
			role={selecting ? 'button' : undefined}
			tabIndex={selecting ? 0 : undefined}
			aria-pressed={selecting ? isSelected : undefined}
			onClick={selecting ? () => onToggleSelected(it.chapterId) : undefined}
			onKeyDown={
				selecting
					? (e) => {
							if (e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) {
								e.preventDefault();
								onToggleSelected(it.chapterId);
							}
						}
					: undefined
			}
		>
			{selecting && (
				<span className="downloads-item__check">
					{isSelected && <Check size={12} strokeWidth={3} />}
				</span>
			)}
			<div className="downloads-item__main">
				<div className="downloads-item__row">
					<span className="downloads-item__manga">{it.mangaTitle}</span>
					<Chip color={meta.color}>{t(meta.labelKey)}</Chip>
				</div>
				<div className="muted downloads-item__chapter">{chapterName}</div>
				{it.status === 'downloading' && (
					<div className="downloads-item__progress">
						<ProgressBar value={total > 0 ? downloaded / total : null} />
						<span className="faint downloads-item__pv">
							{formatDownloadProgress({ downloaded, total })}
						</span>
					</div>
				)}
				{it.status === 'error' && (
					<div className="downloads-item__error">
						{it.error || t('downloads.downloadFailed')}
						{it.retries > 0 && t('downloads.retried', { count: it.retries })}
					</div>
				)}
			</div>
			{!selecting && (
				<div className="downloads-item__acts">
					{it.status === 'error' && (
						<IconButton
							label={t('downloads.retry')}
							disabled={retryPending}
							onClick={() => onRetry(it.chapterId)}
						>
							<RotateCw size={16} />
						</IconButton>
					)}
					{it.status === 'finished' && (
						<a
							className="downloads-item__cbz"
							href={chapterFileUrl(it.chapterId)}
							download
							title={t('downloads.downloadCbz')}
						>
							<DownloadIcon size={14} /> CBZ
						</a>
					)}
					<IconButton
						label={t('downloads.deleteTask')}
						variant="danger"
						disabled={deletePending}
						onClick={() => onDelete(it.chapterId)}
					>
						<Trash2 size={16} />
					</IconButton>
				</div>
			)}
		</div>
	);
});
