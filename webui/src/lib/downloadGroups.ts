import type { Download, DownloadStatus } from '../api/types';

export type DownloadGroup = 'all' | 'active' | 'errors' | 'queue' | 'finished';

export type DownloadGroupCounts = Record<DownloadGroup, number>;

type ItemGroup = Exclude<DownloadGroup, 'all'>;

const GROUP_ORDER: readonly ItemGroup[] = ['active', 'errors', 'queue', 'finished'];

const GROUP_BUTTONS: readonly DownloadGroup[] = ['all', 'active', 'errors', 'queue', 'finished'];

function groupOf(status: DownloadStatus): ItemGroup {
	switch (status) {
		case 'downloading':
			return 'active';
		case 'error':
			return 'errors';
		case 'queued':
		case 'paused':
			return 'queue';
		case 'finished':
			return 'finished';
	}
}

export function groupDownloads(items: readonly Download[]): Record<DownloadGroup, Download[]> {
	const buckets: Record<ItemGroup, Array<{ item: Download; index: number }>> = {
		active: [],
		errors: [],
		queue: [],
		finished: []
	};
	items.forEach((item, index) => {
		buckets[groupOf(item.status)].push({ item, index });
	});

	const byChapterNumber = (a: number | null, b: number | null) => {
		if (a === b) return 0;
		if (a === null) return 1;
		if (b === null) return -1;
		return a - b;
	};
	const byQueueOrder = (a: { item: Download; index: number }, b: { item: Download; index: number }) =>
		a.item.createdAt - b.item.createdAt ||
		a.item.mangaId - b.item.mangaId ||
		byChapterNumber(a.item.chapterNumber, b.item.chapterNumber) ||
		a.index - b.index;
	const byUpdatedAtDesc = (a: { item: Download; index: number }, b: { item: Download; index: number }) =>
		b.item.updatedAt - a.item.updatedAt || a.index - b.index;

	buckets.active.sort(byQueueOrder);
	buckets.queue.sort(byQueueOrder);
	buckets.errors.sort(byUpdatedAtDesc);
	buckets.finished.sort(byUpdatedAtDesc);

	const grouped: Record<DownloadGroup, Download[]> = {
		all: [],
		active: [],
		errors: [],
		queue: [],
		finished: []
	};
	for (const group of GROUP_ORDER) {
		grouped[group] = buckets[group].map(({ item }) => item);
	}
	grouped.all = GROUP_ORDER.flatMap((group) => grouped[group]);
	return grouped;
}

export function downloadGroupCounts(items: readonly Download[]): DownloadGroupCounts {
	const counts: DownloadGroupCounts = {
		all: items.length,
		active: 0,
		errors: 0,
		queue: 0,
		finished: 0
	};
	for (const item of items) counts[groupOf(item.status)] += 1;
	return counts;
}

export function downloadGroupButtons(counts: DownloadGroupCounts): DownloadGroup[] {
	return GROUP_BUTTONS.filter((group) => group !== 'errors' || counts.errors > 0);
}

export function resolveDownloadGroup(
	group: DownloadGroup,
	counts: DownloadGroupCounts
): DownloadGroup {
	return group === 'errors' && counts.errors === 0 ? 'all' : group;
}

export function downloadPortion(
	rows: readonly Download[],
	limit: number
): { rows: Download[]; more: boolean } {
	return { rows: rows.slice(0, limit), more: rows.length > limit };
}
