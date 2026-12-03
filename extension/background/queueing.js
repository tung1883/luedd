import { post } from "./app-link.js";
import { takeReply } from "./detection-list.js";

export async function queueById(id, quality) {
  const { data } = await post("/vid", quality ? { vid: id, quality } : { vid: id });
  takeReply(data);
  return data?.vidQueued === true;
}

export async function qualitiesOf(id) {
  const { data } = await post("/probe-quality", { vid: id }, { timeout: 60000 });
  takeReply(data);
  return Array.isArray(data?.qualityVariants) ? data.qualityVariants : [];
}
