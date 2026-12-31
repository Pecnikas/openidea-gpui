create or replace view order_totals as
select status, count(*) as orders, sum(total) as total
from orders
group by status;
