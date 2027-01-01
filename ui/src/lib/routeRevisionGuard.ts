/**
 * Production route-revision controller shared by DesktopWorkbench async
 * download/clip/DEM/orbit modal producers so navigating away invalidates every
 * in-flight modal publication without cancelling already-submitted transfers.
 */
export interface RouteRevisionController<TRoute extends string> {
  getRouteRevision: () => number;
  nextOpticalDraftSeq: () => number;
  nextAllMatchPreviewSeq: () => number;
  isRouteCurrent: (capturedRouteRevision: number) => boolean;
  isOpticalDraftCurrent: (
    capturedRouteRevision: number,
    capturedOpticalSeq: number,
  ) => boolean;
  isAllMatchPreviewCurrent: (
    capturedRouteRevision: number,
    capturedPreviewSeq: number,
  ) => boolean;
  invalidateOpticalDrafts: () => void;
  invalidateAllMatchPreviews: () => void;
  invalidateAllPendingDrafts: () => void;
  onRouteChange: (nextRoute: TRoute) => boolean;
}

export function createRouteRevisionController<TRoute extends string>(
  initialRoute: TRoute,
): RouteRevisionController<TRoute> {
  let currentRoute = initialRoute;
  let routeRevision = 0;
  let opticalDraftSeq = 0;
  let allMatchPreviewSeq = 0;

  return {
    getRouteRevision: () => routeRevision,
    nextOpticalDraftSeq: () => {
      opticalDraftSeq += 1;
      return opticalDraftSeq;
    },
    nextAllMatchPreviewSeq: () => {
      allMatchPreviewSeq += 1;
      return allMatchPreviewSeq;
    },
    isRouteCurrent: (capturedRouteRevision: number) =>
      capturedRouteRevision === routeRevision,
    isOpticalDraftCurrent: (
      capturedRouteRevision: number,
      capturedOpticalSeq: number,
    ) =>
      capturedRouteRevision === routeRevision &&
      capturedOpticalSeq === opticalDraftSeq,
    isAllMatchPreviewCurrent: (
      capturedRouteRevision: number,
      capturedPreviewSeq: number,
    ) =>
      capturedRouteRevision === routeRevision &&
      capturedPreviewSeq === allMatchPreviewSeq,
    invalidateOpticalDrafts: () => {
      opticalDraftSeq += 1;
    },
    invalidateAllMatchPreviews: () => {
      allMatchPreviewSeq += 1;
    },
    invalidateAllPendingDrafts: () => {
      opticalDraftSeq += 1;
      allMatchPreviewSeq += 1;
    },
    onRouteChange: (nextRoute: TRoute): boolean => {
      if (nextRoute === currentRoute) return false;
      currentRoute = nextRoute;
      routeRevision += 1;
      opticalDraftSeq += 1;
      allMatchPreviewSeq += 1;
      return true;
    },
  };
}
