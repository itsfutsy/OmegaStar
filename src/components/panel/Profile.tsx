import { useEffect, useLayoutEffect, useRef } from "react";
import type { EmployeeDraft, EmployeeView } from "../../api/types";
import { plural } from "../../lib/format";
import { openMember, type PanelTab } from "../../lib/router";
import { Icon } from "../Icon";
import { Tabs } from "../ui";
import { EditText } from "./EditText";
import { Message, RunNow, StateLine } from "./EmployeeActions";
import { Now } from "./Now";
import { Portrait, useBackdrop } from "./Portrait";
import { ProfileJob } from "./ProfileJob";
import { ProfileSettings } from "./ProfileSettings";
import { Schedules } from "./Schedules";
import { saveDetails } from "./saveProfile";
import { SkillsList } from "./SkillsList";
import "./Profile.css";

type Shown = PanelTab | "now";
const TABS: { id: Shown; label: string }[] = [
  { id: "now", label: "Now" }, { id: "job", label: "Job" }, { id: "skills", label: "Skills" }, { id: "work", label: "Routines" }, { id: "profile", label: "Settings" },
];

/**
 * An employee's profile: who they are on a banner in their picture's own colour, then one tab at a time. Everything on
 * it is changed where it is read, saves by itself and can be undone.
 */
export function Profile({ e, tab, focus, short, onClose }: { e: EmployeeView; tab: PanelTab | null; focus: string | null; short: boolean; onClose: () => void }) {
  const shown = tab ?? "now";
  const tabs = TABS.map((t) => t.id === "now" ? { ...t, count: { n: e.working, spoken: `${plural(e.working, "job")} running` } } : t);
  // Now lists their jobs and says what went wrong itself, so the banner doesn't as well.
  const told = shown === "now" && (e.live.length > 0 || e.presence === "attention");
  const back = useBackdrop(e.image ?? null, e.hue);
  const page = useRef<HTMLDivElement>(null);
  const banner = useRef<HTMLElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  // Focus lands on the name when the page opens, so the page is announced and nothing invites typing.
  useEffect(() => { heading.current?.focus({ preventScroll: true }); }, []);
  // A tab opens at its own top, with the banner still scrolled away if it was.
  useLayoutEffect(() => {
    if (page.current && banner.current) page.current.scrollTop = Math.min(page.current.scrollTop, banner.current.offsetHeight);
  }, [shown]);

  const save = (patch: Partial<EmployeeDraft>, said: string) => saveDetails(e.id, patch, said);
  const openFile = (skill: string, file: string) => openMember(e.id, "skills", `file~${skill}~${file}`);
  return (
    <section className={`mpage pf ${short ? "pf-short" : ""}`} aria-label={`${e.name}, ${e.title}`}>
      <div ref={page} className="pf-page">
        <header ref={banner} className="pf-banner" style={back ?? undefined}>
          <div className="pf-who">
            <h2 ref={heading} tabIndex={-1} className="pf-name"><EditText value={e.name} label="Name" required onSave={(name) => save({ name }, "Name saved")} /></h2>
            <div className="pf-title"><EditText value={e.title} label="Title" required onSave={(title) => save({ title }, "Title saved")} /></div>
            <div className="pf-about"><EditText value={e.description.trim()} label="About" placeholder="Say in a line what they do" onSave={(description) => save({ description }, "Description saved")} /></div>
            <div className={`pf-acts ${told ? "pf-told" : ""}`}>
              <div className="pf-btns"><Message e={e} /><RunNow e={e} /></div>
              <StateLine e={e} />
            </div>
          </div>
          <Portrait e={e} onChange={(image) => void save({ image }, image ? "Picture changed" : "Picture removed")} />
          <button className="btn btn-ghost btn-icon pf-close" aria-label="Close" data-tip="Close" onClick={onClose}><Icon name="close" size={16} /></button>
        </header>
        <Tabs<Shown> className="pf-tabs" tabs={tabs} value={shown} onChange={(t) => openMember(e.id, t === "now" ? null : t, null, true)} />
        <div key={shown} className="pf-tab" role="tabpanel" aria-label={TABS.find((t) => t.id === shown)?.label}>
          {shown === "now" ? <Now e={e} /> : null}
          {shown === "job" ? <ProfileJob e={e} onOpenFile={openFile} /> : null}
          {shown === "skills" ? <SkillsList e={e} onOpenFile={openFile} /> : null}
          {shown === "work" ? <Schedules e={e} focus={focus} /> : null}
          {shown === "profile" ? <ProfileSettings e={e} save={save} onGone={onClose} /> : null}
        </div>
      </div>
    </section>
  );
}
