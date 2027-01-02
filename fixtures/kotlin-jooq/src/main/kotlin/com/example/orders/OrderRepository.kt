package com.example.orders

import com.example.orders.db.tables.references.ORDERS
import com.example.orders.db.tables.references.ORDER_ITEMS
import org.jooq.DSLContext
import org.jooq.Records.mapping
import org.jooq.impl.DSL
import java.math.BigDecimal

data class Order(val id: Long?, val customer: String?, val total: BigDecimal?, val status: String?)

data class Item(val title: String, val quantity: Int)

class OrderRepository(private val dsl: DSLContext) {
    fun withStatus(status: String): List<Order> =
        dsl.select(ORDERS.ID, ORDERS.CUSTOMER, ORDERS.TOTAL, ORDERS.STATUS)
            .from(ORDERS)
            .where(ORDERS.STATUS.eq(status))
            .orderBy(ORDERS.ID)
            .fetch(mapping(::Order))

    /** Stores the order with its items, or nothing when one of them fails. */
    fun place(customer: String, total: BigDecimal, items: List<Item>): Long =
        dsl.transactionResult { configuration ->
            val tx = configuration.dsl()
            val id = tx.insertInto(ORDERS)
                .set(ORDERS.CUSTOMER, customer)
                .set(ORDERS.TOTAL, total)
                .returningResult(ORDERS.ID)
                .fetchOne(ORDERS.ID)!!
            for (item in items) {
                tx.insertInto(ORDER_ITEMS)
                    .set(ORDER_ITEMS.ORDER_ID, id)
                    .set(ORDER_ITEMS.TITLE, item.title)
                    .set(ORDER_ITEMS.QUANTITY, item.quantity)
                    .execute()
            }
            id
        }

    // Plain SQL, coloured in the editor.
    fun countAbove(limit: BigDecimal): Int =
        dsl.resultQuery(
            """
            select count(*)
            from orders
            where total > ?
            """.trimIndent(),
            limit,
        ).fetchOne(0, Int::class.java) ?: 0

    fun close(id: Long): Int =
        dsl.execute("update orders set status = 'CLOSED' " + "where id = ?", id)

    fun largest(): BigDecimal? =
        dsl.fetchValue("select max(total) from orders where status <> 'CLOSED'") as BigDecimal?

    // Names written out: Navigate › Related Symbol works on them too.
    fun statuses(): List<String> =
        dsl.select(DSL.field(DSL.name("order_totals", "status"), String::class.java))
            .from(DSL.table("order_totals"))
            .fetch { it.value1() }
}
