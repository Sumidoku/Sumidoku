import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Download as DownloadIcon, Pause, Play, RotateCw, Trash2 } from 'lucide-react';
import { api } from '../api/client';
import {
	useDeleteDownload,
	useDeleteDownloadChapters,
	useDownloadsClear,
	useDownloadsStart,
	useDownloadsStop,
	useEnqueueDownloads
} from '../api/hooks';
import type { Download } from '../api/types';
import type { DownloadChapterEvent, EventSnapshot } from '../api/protocol';
import { applyDownloadEvent, applyRetrySuccess, mergeDownloadResponse } from '../lib/downloadEvents';
import {
	downloadGroupButtons,
	downloadGroupCounts,
	downloadPortion,
	groupDownloads,
	resolveDownloadGroup
} from '../lib/downloadGroups';
import type { DownloadGroup } from '../lib/downloadGroups';
import {
	BatchActionBar,
	Button,
	EmptyState,
	InfiniteList,
	PageHeader,
	SegmentedControl,
	Skeleton,
	pushToast
} from '../components';
import { sse } from '../api/sse';
import { DownloadRow } from './DownloadRow';
import './downloads.css';

const GROUP_LABEL_KEYS: Record<DownloadGroup, string> = {
	all: 'downloads.groupAll',
	active: 'downloads.groupActive',
	errors: 'downloads.groupErrors',
	queue: 'downloads.groupQueue',
	finished: 'downloads.groupFinished'
};

const PORTION_STEP = 50;

export default function DownloadsPage() {
	const { t } = useTranslation();
	const [items, setItems] = useState<Download[]>([]);
	const [running, setRunning] = useState(false);
	const [online, setOnline] = useState(false);
	const [loading, setLoading] = useState(true);
	const [busy, setBusy] = useState(false);
	const [selecting, setSelecting] = useState(false);
	const [selected, setSelected] = useState<Set<number>>(new Set());
	const [batchBusy, setBatchBusy] = useState(false);
	const [view, setView] = useState<{ group: DownloadGroup; limit: number }>({
		group: 'all',
		limit: PORTION_STEP
	});

	const start = useDownloadsStart();
	const stop = useDownloadsStop();
	const clear = useDownloadsClear();
	const del = useDeleteDownload();
	const deleteBatch = useDeleteDownloadChapters();
	const enqueue = useEnqueueDownloads();

	// Event callbacks outside the effect can't close over the latest list, so sync via a ref; all writes go through applyItems
	const itemsRef = useRef<Download[]>([]);
	const applyItems = useCallback((next: Download[] | ((cur: Download[]) => Download[])) => {
		const value = typeof next === 'function' ? next(itemsRef.current) : next;
		itemsRef.current = value;
		setItems(value);
	}, []);

	const tRef = useRef(t);
	tRef.current = t;
	const enqueueRef = useRef(enqueue);
	enqueueRef.current = enqueue;
	const delRef = useRef(del);
	delRef.current = del;

	// Events carry only chapterId, so unseen rows need their metadata; coalesced fetches replay the latest event instead of overwriting it
	const refetchingRef = useRef(false);
	const refreshAgainRef = useRef(false);
	const snapshotVersionRef = useRef(0);
	const pendingEventsRef = useRef(new Map<number, DownloadChapterEvent>());
	async function refreshMissing() {
		if (refetchingRef.current) {
			refreshAgainRef.current = true;
			return;
		}
		refetchingRef.current = true;
		try {
			do {
				refreshAgainRef.current = false;
				const snapshotVersion = snapshotVersionRef.current;
				const response = await api<Download[]>('/downloads');
				if (snapshotVersion === snapshotVersionRef.current) {
					applyItems((cur) => mergeDownloadResponse(cur, response, pendingEventsRef.current));
					pendingEventsRef.current.clear();
				}
			} while (refreshAgainRef.current);
		} finally {
			refetchingRef.current = false;
			refreshAgainRef.current = false;
			pendingEventsRef.current.clear();
		}
	}

	useEffect(() => {
		let receivedEvent = false;

		function onSnapshot(msg: unknown) {
			const m = msg as EventSnapshot;
			if (m.type !== 'snapshot') return;
			receivedEvent = true;
			snapshotVersionRef.current += 1;
			refreshAgainRef.current = false;
			pendingEventsRef.current.clear();
			applyItems(m.downloads);
			setRunning(m.running);
			setLoading(false);
		}

		function onRunning(msg: unknown) {
			receivedEvent = true;
			setRunning((msg as { running: boolean }).running);
		}

		function onDownload(msg: unknown) {
			const m = msg as DownloadChapterEvent;
			receivedEvent = true;
			const missing = !itemsRef.current.some((it) => it.chapterId === m.chapterId);
			if (refetchingRef.current || missing) pendingEventsRef.current.set(m.chapterId, m);
			if (refetchingRef.current) refreshAgainRef.current = true;
			applyItems((cur) => applyDownloadEvent(cur, m));
			if (missing) void refreshMissing();
		}

		const unsubStatus = sse.onStatus(setOnline);
		const unsubSnapshot = sse.on('snapshot', onSnapshot);
		const unsubRunning = sse.on('running', onRunning);
		const unsubDownload = sse.on('download', onDownload);
		const onDownloadsInvalidated = () => void refreshMissing();
		window.addEventListener('sumidoku:downloads-invalidated', onDownloadsInvalidated);
		void (async () => {
			try {
				const initial = await api<Download[]>('/downloads');
				if (!receivedEvent) applyItems(initial);
			} finally {
				setLoading(false);
			}
		})();
		return () => {
			unsubStatus();
			unsubSnapshot();
			unsubRunning();
			unsubDownload();
			window.removeEventListener('sumidoku:downloads-invalidated', onDownloadsInvalidated);
		};
		// applyItems/refreshMissing only touch refs and setState, so the first-render closure is fine; subscribe once
	}, []);

	const grouped = useMemo(() => groupDownloads(items), [items]);
	const counts = useMemo(() => downloadGroupCounts(items), [items]);
	const shownGroup = resolveDownloadGroup(view.group, counts);
	const shown = grouped[shownGroup];
	const portion = downloadPortion(shown, view.limit);

	useEffect(() => {
		if (view.group === 'errors' && counts.errors === 0) {
			setView({ group: 'all', limit: PORTION_STEP });
			setSelected(new Set());
		}
	}, [view.group, counts.errors]);

	// Clearing hides terminal entries from this list while retaining downloaded files for offline reading.
	const hasClearable = items.some((it) => it.status === 'finished' || it.status === 'error');

	// Selection is derived against the live list, so rows removed by events never linger in the count
	const selectedItems = useMemo(
		() => shown.filter((it) => selected.has(it.chapterId)),
		[shown, selected]
	);
	const allSelected = shown.length > 0 && shown.every((it) => selected.has(it.chapterId));
	const selectedErrors = useMemo(
		() => selectedItems.filter((it) => it.status === 'error'),
		[selectedItems]
	);

	async function toggleRunning() {
		setBusy(true);
		try {
			const res = await (running ? stop : start).mutateAsync();
			setRunning(res.running);
		} finally {
			setBusy(false);
		}
	}

	async function clearFinished() {
		setBusy(true);
		try {
			const res = await clear.mutateAsync();
			await refreshMissing();
			pushToast(t('downloads.cleared', { count: res.cleared }), 'info');
		} finally {
			setBusy(false);
		}
	}

	const toggleSelected = useCallback((chapterId: number) => {
		setSelected((prev) => {
			const next = new Set(prev);
			if (next.has(chapterId)) next.delete(chapterId);
			else next.add(chapterId);
			return next;
		});
	}, []);

	const retryRow = useCallback((chapterId: number) => {
		enqueueRef.current.mutate([chapterId], {
			onSuccess: () => applyItems((cur) => applyRetrySuccess(cur, [chapterId]))
		});
	}, [applyItems]);

	const deleteRow = useCallback((chapterId: number) => {
		delRef.current.mutate(chapterId, {
			onSuccess: () => {
				applyItems((cur) => cur.filter((x) => x.chapterId !== chapterId));
				pushToast(tRef.current('downloads.deleted'), 'info');
			}
		});
	}, [applyItems]);

	function toggleAll() {
		setSelected(allSelected ? new Set() : new Set(shown.map((it) => it.chapterId)));
	}

	function changeGroup(next: DownloadGroup) {
		if (next === view.group) return;
		setView({ group: next, limit: PORTION_STEP });
		setSelected(new Set());
		// At the bottom the new list's end stays in view, and the observer never fires again.
		window.scrollTo(0, 0);
	}

	function loadMore() {
		setView((cur) => ({ ...cur, limit: cur.limit + PORTION_STEP }));
	}

	function exitSelect() {
		setSelecting(false);
		setSelected(new Set());
	}

	async function retrySelected() {
		const ids = selectedErrors.map((it) => it.chapterId);
		if (ids.length === 0) return;
		setBatchBusy(true);
		try {
			await enqueue.mutateAsync(ids);
			// Only rows still errored move to queued; an event that already advanced the row keeps its state
			applyItems((cur) => applyRetrySuccess(cur, ids));
			pushToast(t('downloads.retryQueued', { count: ids.length }), 'info');
		} catch {
			pushToast(t('downloads.retryFailed'), 'error');
		} finally {
			setBatchBusy(false);
		}
	}

	async function batchDelete() {
		const ids = selectedItems.map((it) => it.chapterId);
		if (ids.length === 0) return;
		setBatchBusy(true);
		try {
			// One batch request: select-all covers the whole group, so per-row DELETEs would fan out
			// into thousands of concurrent write transactions.
			await deleteBatch.mutateAsync(ids);
			applyItems((cur) => cur.filter((x) => !selected.has(x.chapterId)));
			pushToast(t('downloads.deletedSelected', { count: ids.length }), 'info');
		} catch {
			pushToast(t('downloads.deleteFailed'), 'error');
			void refreshMissing();
		} finally {
			setBatchBusy(false);
		}
	}

	// Clearing or deleting the last task while selecting would leave a dead selection bar
	useEffect(() => {
		if (selecting && shown.length === 0) exitSelect();
	}, [selecting, shown.length]);

	return (
		<div className="page container">
			<PageHeader
				title={t('common.nav.downloads')}
				actions={
					selecting ? (
						<>
							<Button size="sm" onClick={toggleAll}>
								{allSelected ? t('downloads.deselectAll') : t('downloads.selectAll')}
							</Button>
							<span className="downloads-sel-count">
								{t('downloads.selectedShort', { count: selectedItems.length })}
							</span>
							<Button size="sm" onClick={exitSelect}>
								{t('downloads.done')}
							</Button>
						</>
					) : (
						<>
							<span
								className={online ? 'ws-dot ws-dot--on' : 'ws-dot'}
								title={online ? t('downloads.wsOk') : t('downloads.wsDown')}
							/>
							<Button
								variant={running ? 'ghost' : 'primary'}
								disabled={busy}
								onClick={() => void toggleRunning()}
							>
								{running ? <Pause size={14} /> : <Play size={14} />}
								{running ? t('downloads.pause') : t('downloads.start')}
							</Button>
							<Button disabled={busy || !hasClearable} onClick={() => void clearFinished()}>
								{t('downloads.clearFinished')}
							</Button>
							<Button disabled={shown.length === 0} onClick={() => setSelecting(true)}>
								{t('downloads.select')}
							</Button>
						</>
					)
				}
			/>
			<p className="faint downloads-clear-hint">{t('downloads.clearFinishedHint')}</p>

			<div className="downloads-groups">
				<SegmentedControl
					aria-label={t('downloads.groupAria')}
					options={downloadGroupButtons(counts).map((key) => ({
						value: key,
						label: `${t(GROUP_LABEL_KEYS[key])} ${counts[key]}`
					}))}
					value={shownGroup}
					onChange={changeGroup}
				/>
			</div>

			{loading ? (
				<div className="downloads-list">
					{Array.from({ length: 4 }, (_, i) => (
						<Skeleton key={i} height={72} />
					))}
				</div>
			) : grouped.all.length === 0 ? (
				<EmptyState
					icon={DownloadIcon}
					title={t('downloads.emptyTitle')}
					hint={t('downloads.emptyHint')}
				/>
			) : shown.length === 0 ? (
				<p className="faint downloads-groups__empty">{t('downloads.groupEmpty')}</p>
			) : (
				<InfiniteList
					key={shownGroup}
					hasNextPage={portion.more}
					isFetching={false}
					endText=""
					onLoadMore={loadMore}
				>
					<div className={selecting ? 'downloads-list downloads-list--selecting' : 'downloads-list'}>
						{portion.rows.map((it) => (
							<DownloadRow
								key={it.chapterId}
								item={it}
								selecting={selecting}
								selected={selected.has(it.chapterId)}
								retryPending={enqueue.isPending}
								deletePending={del.isPending}
								onToggleSelected={toggleSelected}
								onRetry={retryRow}
								onDelete={deleteRow}
							/>
						))}
					</div>
				</InfiniteList>
			)}
			{selecting && (
				<BatchActionBar count={t('downloads.selectedShort', { count: selectedItems.length })}>
					<Button
						size="sm"
						variant="primary"
						disabled={batchBusy || selectedErrors.length === 0}
						onClick={() => void retrySelected()}
					>
						<RotateCw size={14} />
						{t('downloads.retry')}
					</Button>
					<Button
						size="sm"
						variant="danger"
						disabled={batchBusy || selectedItems.length === 0}
						onClick={() => void batchDelete()}
					>
						<Trash2 size={14} />
						{t('downloads.delete')}
					</Button>
				</BatchActionBar>
			)}
		</div>
	);
}
