import { useEffect, useRef } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { useTranslation } from 'react-i18next';
import {
	qk,
	useCancelChapterCacheReconcile,
	useChapterCacheReconcile,
	useStartChapterCacheReconcile
} from '../../api/hooks';
import type { ReconcileStatus } from '../../api/types';
import { Button, Chip, ProgressBar } from '../../components';
import type { ChipColor } from '../../components';
import { relativeTime } from '../../lib/format';

const STATUS_META: Record<ReconcileStatus['status'], { key: string; color: ChipColor }> = {
	idle: { key: 'settings.chapterCacheReconcileStatusIdle', color: 'default' },
	running: { key: 'settings.chapterCacheReconcileStatusRunning', color: 'accent' },
	completed: { key: 'settings.chapterCacheReconcileStatusCompleted', color: 'success' },
	failed: { key: 'settings.chapterCacheReconcileStatusFailed', color: 'danger' },
	cancelled: { key: 'settings.chapterCacheReconcileStatusCancelled', color: 'warning' }
};

export function ChapterCacheReconcile() {
	const { t } = useTranslation();
	const qc = useQueryClient();
	const { data, isError } = useChapterCacheReconcile();
	const start = useStartChapterCacheReconcile();
	const cancel = useCancelChapterCacheReconcile();
	const running = data?.status === 'running';

	const wasRunning = useRef(false);
	useEffect(() => {
		if (wasRunning.current && !running) void qc.invalidateQueries({ queryKey: qk.chapterCache });
		wasRunning.current = running;
	}, [running, qc]);

	if (isError) {
		return (
			<div className="settings-reconcile">
				<span className="settings-reconcile__title">{t('settings.chapterCacheReconcileTitle')}</span>
				<p className="settings-backup__warn">{t('settings.chapterCacheReconcileLoadFailed')}</p>
			</div>
		);
	}
	if (!data) return null;
	const meta = STATUS_META[data.status];
	return (
		<div className="settings-reconcile">
			<div className="settings-reconcile__head">
				<span className="settings-reconcile__title">{t('settings.chapterCacheReconcileTitle')}</span>
				<span aria-live="polite">
					<Chip color={meta.color}>{t(meta.key)}</Chip>
				</span>
			</div>
			{running && (
				<>
					<ProgressBar value={data.total > 0 ? data.processed / data.total : null} />
					<p className="settings-reconcile__meta">
						{data.total > 0
							? t('settings.chapterCacheReconcileProgress', {
									processed: data.processed,
									total: data.total
								})
							: t('settings.chapterCacheReconcileCounting')}
					</p>
					<p className="settings-reconcile__meta">{t('settings.chapterCacheReconcileStatsHint')}</p>
				</>
			)}
			{!running && data.finishedAt !== null && (
				<p className="settings-reconcile__meta">
					{t('settings.chapterCacheReconcileLastRun', {
						time: relativeTime(data.finishedAt),
						processed: data.processed
					})}
				</p>
			)}
			{data.error && (
				<p className="settings-backup__warn">
					{t('settings.chapterCacheReconcileError', { error: data.error })}
				</p>
			)}
			<div className="settings-reconcile__actions">
				<Button
					variant="primary"
					loading={running || start.isPending}
					disabled={running || start.isPending}
					onClick={() => start.mutate()}
				>
					{t('settings.chapterCacheReconcileRun')}
				</Button>
				{running && (
					<Button disabled={data.cancelRequested || cancel.isPending} onClick={() => cancel.mutate()}>
						{t('settings.chapterCacheReconcileCancel')}
					</Button>
				)}
			</div>
		</div>
	);
}
