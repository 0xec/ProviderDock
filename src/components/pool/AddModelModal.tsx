import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Alert, App as AntApp, Button, Checkbox, Empty, Flex, Input, Modal, Tag, Typography } from "antd";
import { PlusOutlined, ReloadOutlined, SearchOutlined } from "@ant-design/icons";
import { api, type Subscription } from "../../api";

const { Text } = Typography;

export function AddModelModal({ open, sub, onClose, onDone }: { open: boolean; sub: Subscription; onClose: () => void; onDone: (msg: string) => void }) {
  const { t } = useTranslation();
  const [remote, setRemote] = useState<string[]>([]);
  const [loading, setLoading] = useState(false);
  const [err, setErr] = useState("");
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<string[]>([]);
  const { message } = AntApp.useApp();

  useEffect(() => {
    if (!open) {
      fetchSeqRef.current += 1;
      return;
    }
    setSelected([]);
    setQuery("");
    setErr("");
    setRemote([]);
    // 打开对话框时自动拉取一次远端模型，免去手动点击。
    void fetchRemote(true);
    return () => {
      fetchSeqRef.current += 1;
    };
  }, [open, sub.id]);

  useEffect(() => {
    // 远端目录刷新后，旧目录中已不存在的模型不再保留选中状态。
    const remoteSet = new Set(remote);
    setSelected((prev) => prev.filter((id) => remoteSet.has(id)));
  }, [remote]);

  const fetchSeqRef = useRef(0);
  const [submitting, setSubmitting] = useState(false);

  const fetchRemote = async (silent = false) => {
    const reqId = ++fetchSeqRef.current;
    const targetSubId = sub.id;
    setLoading(true);
    setErr("");
    try {
      const r = await api.fetchRemoteModels(targetSubId);
      const list = await api.remoteCatalog(targetSubId);
      if (reqId !== fetchSeqRef.current) return;
      setRemote(list);
      const clean = (r.toast || "").replace(/^[✓⟳★↺⚠]\s*/u, "").trim();
      if (r.ok) {
        if (!silent) message.success(clean || t("pool.addModelModal.fetchedToast", { count: list.length }));
      } else {
        const reason = r.error ?? t("pool.addModelModal.fetchFailedFallback");
        setErr(reason);
        message.error(t("pool.addModelModal.fetchFailed", { error: reason }));
      }
    } catch (e) {
      if (reqId !== fetchSeqRef.current) return;
      const reason = e instanceof Error ? e.message : String(e);
      setErr(reason);
      message.error(t("pool.addModelModal.fetchFailed", { error: reason }));
    } finally {
      if (reqId === fetchSeqRef.current) {
        setLoading(false);
      }
    }
  };

  const existing = new Set(sub.models.map((m) => m.id));
  const trimmedQuery = query.trim();
  const keyword = trimmedQuery.toLowerCase();
  const filteredRemote = keyword
    ? remote.filter((id) => id.toLowerCase().includes(keyword))
    : remote;
  const filteredAvailable = filteredRemote.filter((id) => !existing.has(id));
  const selectedSet = new Set(selected);
  const remoteSet = new Set(remote);
  // 提交前再次按最新远端目录过滤，避免目录切换与点击添加之间出现竞态。
  const validSelected = selected.filter((id) => remoteSet.has(id) && !existing.has(id));
  const allFilteredSelected =
    filteredAvailable.length > 0 &&
    filteredAvailable.every((id) => selectedSet.has(id));
  const someFilteredSelected =
    filteredAvailable.some((id) => selectedSet.has(id)) && !allFilteredSelected;

  const add = async () => {
    if (submitting) return;
    if (validSelected.length === 0) return onClose();
    setSubmitting(true);
    try {
      onDone((await api.addModels(sub.id, validSelected)) || t("pool.addModelModal.addedFallback"));
    } catch (e) {
      message.error(t("pool.addModelModal.addFailed", { error: e instanceof Error ? e.message : String(e) }));
    } finally {
      setSubmitting(false);
    }
  };

  const addCustom = async () => {
    if (submitting || !trimmedQuery) return;
    setSubmitting(true);
    try {
      onDone((await api.addModels(sub.id, [trimmedQuery])) || t("pool.addModelModal.addedFallback"));
    } catch (e) {
      message.error(t("pool.addModelModal.addFailed", { error: e instanceof Error ? e.message : String(e) }));
    } finally {
      setSubmitting(false);
    }
  };

  const toggleAll = () => {
    if (allFilteredSelected) {
      const filteredSet = new Set(filteredAvailable);
      setSelected((prev) => prev.filter((id) => !filteredSet.has(id)));
    } else {
      setSelected((prev) => Array.from(new Set([...prev, ...filteredAvailable])));
    }
  };

  const toggleOne = (id: string, checked: boolean) => {
    setSelected((prev) =>
      checked ? (prev.includes(id) ? prev : [...prev, id]) : prev.filter((x) => x !== id)
    );
  };

  const canAddCustom =
    Boolean(trimmedQuery) &&
    !existing.has(trimmedQuery) &&
    !remote.includes(trimmedQuery);

  return (
    <Modal
      open={open}
      title={t("pool.addModelModal.title", { name: sub.name })}
      onCancel={onClose}
      onOk={add}
      confirmLoading={submitting}
      okText={validSelected.length > 0 ? t("pool.addModelModal.okAddCount", { count: validSelected.length }) : t("pool.addModelModal.okAdd")}
      okButtonProps={{ disabled: validSelected.length === 0 }}
      cancelText={t("common.cancel")}
      width={600}
    >
      <Flex justify="space-between" align="center" style={{ marginBottom: 10 }}>
        <Button icon={<ReloadOutlined />} loading={loading} onClick={() => void fetchRemote(false)}>
          {t("pool.addModelModal.fetchButton")}
        </Button>
        <Text type="secondary" style={{ fontSize: 12 }}>
          {remote.length > 0
            ? `${t("pool.addModelModal.fetchedCount", { count: remote.length })}${validSelected.length > 0 ? t("pool.addModelModal.selectedCount", { count: validSelected.length }) : ""}`
            : loading
              ? t("pool.addModelModal.fetching")
              : t("pool.addModelModal.clickToFetch")}
        </Text>
      </Flex>
      <Input
        allowClear
        prefix={<SearchOutlined />}
        placeholder={t("pool.addModelModal.searchPlaceholder")}
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        style={{ marginBottom: 12 }}
      />
      {err && <Alert type="warning" showIcon message={err} style={{ marginBottom: 12 }} />}
      {filteredRemote.length > 0 && (
        <Flex justify="space-between" align="center" style={{ marginBottom: 8 }}>
          <Checkbox
            checked={allFilteredSelected}
            indeterminate={someFilteredSelected}
            disabled={filteredAvailable.length === 0}
            onChange={toggleAll}
          >
            {t("pool.addModelModal.selectAllAvailable", { count: filteredAvailable.length })}
          </Checkbox>
          <Text type="secondary" style={{ fontSize: 12 }}>{t("pool.addModelModal.alreadyExistsHint")}</Text>
        </Flex>
      )}
      <div style={{ maxHeight: 360, overflow: "auto" }}>
        {remote.length === 0 ? (
          <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description={t("pool.addModelModal.emptyRemote")} />
        ) : filteredRemote.length === 0 ? (
          <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description={t("pool.addModelModal.emptyFiltered", { query: trimmedQuery })} />
        ) : (
          <Flex vertical gap={6}>
            {filteredRemote.map((id) => (
              <Checkbox
                key={id}
                checked={selectedSet.has(id)}
                disabled={existing.has(id)}
                onChange={(e) => toggleOne(id, e.target.checked)}
              >
                <Text code>{id}</Text>
                {existing.has(id) && <Tag style={{ marginLeft: 8 }}>{t("pool.addModelModal.existsTag")}</Tag>}
              </Checkbox>
            ))}
          </Flex>
        )}
      </div>
      {canAddCustom && (
        <Flex justify="space-between" align="center" style={{ marginTop: 10 }}>
          <Text type="secondary" style={{ fontSize: 12 }}>
            {t("pool.addModelModal.customHint")}
          </Text>
          <Button size="small" icon={<PlusOutlined />} onClick={addCustom}>
            {t("pool.addModelModal.addCustomButton", { id: trimmedQuery })}
          </Button>
        </Flex>
      )}
    </Modal>
  );
}
