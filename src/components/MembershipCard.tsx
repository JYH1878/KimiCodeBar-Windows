import { useTranslation } from "react-i18next";

/** 旧会员枚举对应的官方名称。新套餐使用服务端提供的正式标题。 */
const LEVEL_NAMES: Record<string, string> = {
  LEVEL_FREE: "Andante",
  LEVEL_BASIC: "Moderato",
  LEVEL_INTERMEDIATE: "Allegretto",
  LEVEL_ADVANCED: "Allegro",
};

interface MembershipCardProps {
  /** LEVEL_FREE / LEVEL_BASIC / LEVEL_INTERMEDIATE / LEVEL_ADVANCED，可能缺失 */
  level?: string;
}

/** 会员等级小卡（档位名 Andante 等为官方名称，不翻译） */
export function MembershipCard({ level }: MembershipCardProps) {
  const { t } = useTranslation();
  const title = level?.trim();
  const name = !title ? t("membership.unknown")
    : title.startsWith("LEVEL_") ? (LEVEL_NAMES[title] ?? t("membership.unknown")) : title;
  return (
    <div className="pcard mini-card">
      <div className="mini-title">{t("membership.title")}</div>
      <div className="mini-value">{name}</div>
    </div>
  );
}
