import { DesktopServiceStatus } from "../../components/DesktopServiceStatus";
import { desktopService } from "../../../store/desktopService";
import { Show, createSignal } from "solid-js";
import { Icon } from "../../lib/icons";
import { Actions, Group, SectionHead } from "./ui";
import { ServiceModeReview } from "./ServiceModeReview";
import { ServiceRefresh } from "./ServiceRefresh";
import { ServiceFirstChoice } from "./ServiceFirstChoice";
import LoginEntrySetting from "./LoginEntrySetting";
import { WindowsServiceSetup } from "./WindowsServiceSetup";
import { tr, trNoop } from "../../../i18n";
import { lazyView } from "../../lazy-view";
import { LazyBoundary } from "../../lazy-boundary";
const MigrationReportDialog = lazyView(() => import("../../components/MigrationReportDialog"), (m) => m.MigrationReportDialog);

export function ServiceSection() {
  const [reportOrigin, setReportOrigin] = createSignal<HTMLElement>();
  return (
    <>
      <SectionHead title={trNoop("Background service")} />
      <Group title={trNoop("This computer")}>
        <Show when={desktopService.state()} fallback={<p class="set-group-hint">{tr("Service status unavailable")}</p>}>
          <DesktopServiceStatus counts />
        </Show>
      </Group>
      <ServiceModeReview />
      <ServiceFirstChoice />
      <ServiceRefresh />
      <WindowsServiceSetup />
      <LoginEntrySetting />
      <Group title={trNoop("Diagnostics")} anchor="migration">
        <Actions>
          <button type="button" class="btn" onClick={event => setReportOrigin(event.currentTarget)}>
            <Icon name="file-text" size={16} />{tr("Migration report…")}
          </button>
        </Actions>
      </Group>
      <Show when={reportOrigin()}>{origin => <LazyBoundary floating>
        <MigrationReportDialog origin={origin()} close={() => setReportOrigin(undefined)} />
      </LazyBoundary>}</Show>
    </>
  );
}
